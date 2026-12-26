//! Where a dictation stage runs, and when failed cleanup is retried on the fallback source the
//! person chose.

use super::engine_label;

/// Where one stage of a dictation runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum StageSource {
    /// This computer: a model the app runs itself.
    BuiltIn,
    /// An OpenAI-compatible server the person runs.
    LocalServer,
    Cloud,
}

impl StageSource {
    /// What the source is called inside an engine label's fallback marker.
    pub fn label_name(self) -> &'static str {
        match self {
            StageSource::BuiltIn => engine_label::LOCAL,
            StageSource::LocalServer => "server",
            StageSource::Cloud => engine_label::CLOUD,
        }
    }
}

/// Why a cleanup request failed: the host, or the request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CleanupFailure {
    /// The host never served the request: refused, unresolvable, dropped, TLS.
    HostUnreachable,
    TimedOut,
    /// The host answered that it cannot serve right now (5xx, 408, 429).
    TemporarilyUnavailable(u16),
    /// The host answered that it will not serve this request (other 4xx).
    Rejected(u16),
    /// A 200 whose body does not match the contract.
    MalformedResponse,
    /// A model answered and the answer was unusable: empty, cut off, an echoed prompt, or the
    /// instruction guard tripped.
    UnusableOutput,
    Cancelled,
    Unknown,
}

/// A non-200 status read as a failure.
pub fn cleanup_failure_for_status(status: u16) -> CleanupFailure {
    if status >= 500 || status == 408 || status == 429 {
        CleanupFailure::TemporarilyUnavailable(status)
    } else {
        CleanupFailure::Rejected(status)
    }
}

/// Whether a failure of this kind is retried on the fallback source: the host's failures are,
/// rejections of the request itself are not.
pub fn retries_on_fallback_source(failure: CleanupFailure) -> bool {
    match failure {
        CleanupFailure::HostUnreachable
        | CleanupFailure::TimedOut
        | CleanupFailure::TemporarilyUnavailable(_)
        | CleanupFailure::MalformedResponse => true,
        CleanupFailure::Rejected(_)
        | CleanupFailure::UnusableOutput
        | CleanupFailure::Cancelled
        | CleanupFailure::Unknown => false,
    }
}

/// Which source takes over when `chosen`'s cleanup fails, or `None`: only the fallback the
/// person chose, never the source that just failed, and never a server with no address.
pub fn cleanup_fallback_target(
    chosen: StageSource,
    fallback: Option<StageSource>,
    server_is_configured: bool,
) -> Option<StageSource> {
    let fallback = fallback.filter(|f| *f != chosen)?;
    if fallback == StageSource::LocalServer && !server_is_configured {
        return None;
    }
    Some(fallback)
}

#[cfg(test)]
mod tests {
    use super::*;
    use StageSource::{BuiltIn, Cloud, LocalServer};

    fn target(chosen: StageSource, fallback: Option<StageSource>) -> Option<StageSource> {
        cleanup_fallback_target(chosen, fallback, true)
    }

    fn retries(status: u16) -> bool {
        retries_on_fallback_source(cleanup_failure_for_status(status))
    }

    #[test]
    fn there_is_a_fallback_only_when_one_can_serve() {
        assert_eq!(target(Cloud, None), None);
        assert_eq!(target(LocalServer, None), None);
        assert_eq!(target(Cloud, Some(LocalServer)), Some(LocalServer));
        assert_eq!(target(LocalServer, Some(Cloud)), Some(Cloud));
        assert_eq!(target(Cloud, Some(BuiltIn)), Some(BuiltIn));
        assert_eq!(target(BuiltIn, Some(Cloud)), Some(Cloud));
        assert_eq!(target(Cloud, Some(Cloud)), None);
        assert_eq!(cleanup_fallback_target(Cloud, Some(Cloud), false), None);
        assert_eq!(
            cleanup_fallback_target(Cloud, Some(LocalServer), false),
            None
        );
    }

    #[test]
    fn the_hosts_failures_go_to_the_fallback() {
        for status in [500, 502, 503, 408, 429] {
            assert!(retries(status), "{status}");
        }
        for failure in [
            CleanupFailure::HostUnreachable,
            CleanupFailure::TimedOut,
            CleanupFailure::MalformedResponse,
        ] {
            assert!(retries_on_fallback_source(failure), "{failure:?}");
        }
    }

    #[test]
    fn verdicts_stay_put() {
        for status in [401, 403, 400, 404, 413] {
            assert!(!retries(status), "{status}");
        }
        for failure in [
            CleanupFailure::UnusableOutput,
            CleanupFailure::Unknown,
            CleanupFailure::Cancelled,
        ] {
            assert!(!retries_on_fallback_source(failure), "{failure:?}");
        }
    }

    #[test]
    fn the_label_names_both_sides() {
        let cloud = engine_label::cloud("groq", "openai/gpt-oss-20b");
        let local = engine_label::local_file("cleanup-v2.gguf");
        let cloud_after_local = engine_label::after_failed(BuiltIn.label_name(), &cloud);
        let local_after_cloud = engine_label::after_failed(Cloud.label_name(), &local);
        assert_eq!(
            cloud_after_local,
            "groq:openai/gpt-oss-20b (after local failed)"
        );
        assert_eq!(
            local_after_cloud,
            "local:file:cleanup-v2.gguf (after cloud failed)"
        );
        assert_eq!(
            engine_label::failed_source(&cloud_after_local),
            Some("local")
        );
        assert_eq!(
            engine_label::failed_source(&local_after_cloud),
            Some("cloud")
        );
        assert_eq!(engine_label::failed_source(&cloud), None);
        assert_eq!(engine_label::producer(&local_after_cloud), local);
        assert_eq!(
            engine_label::failed(LocalServer.label_name()),
            "none (after server failed)"
        );
    }
}
