//! Dictation's reads of the focused app, each off the dictation thread: the text around the
//! cursor at key down, the target field at key up, and the field's contents after the paste.
//! The text is private, so the log gets only lengths and counts.

use crate::settings::Settings;
use std::sync::mpsc::{self, Receiver};
use std::time::Instant;
use utter_core::context::cursor_context::{CHARACTER_BOUND, CursorContext};
use utter_core::context::{dictation_join, proper_noun_filter};
use utter_core::dictation::delivery_readback;
use utter_core::dictation::delivery_target::{self, Change, DeliveryOutcome, TargetComparison};
use utter_platform::context::{self, App, FieldText, Target};

/// What was read around the cursor when a dictation started.
#[derive(Debug, Default)]
pub struct ContextRead {
    /// The text before, after and selected at the cursor, and names found on screen.
    pub cursor: CursorContext,
    /// The field `cursor` was read in; `None` when nothing was read.
    pub field: Option<Target>,
    /// Whether the cursor is in a password field; `None` when that is not known.
    pub password: Option<bool>,
    /// How long the read took; `None` when nothing was read.
    pub read_ms: Option<i64>,
    /// Cursor Context's summary, arriving later, when it was asked for.
    pub summary: Option<Receiver<String>>,
}

/// Asks Cursor Context for a summary, given the app, its window title and the cursor read;
/// `None` when it is off or does not answer.
pub type AskContext = Box<dyn FnOnce(&App, Option<&str>, &CursorContext) -> Option<String> + Send>;

/// Reads the text around the cursor in `app` once, on its own thread, unless reading is off in
/// Settings, or the app is Utter itself. After the read, the same thread calls
/// `ask` with the app, its focused window's title and the read, unless the field is, or may be, a
/// password field.
pub fn start_read(
    app: Option<App>,
    settings: &Settings,
    ask: Option<AskContext>,
) -> Receiver<ContextRead> {
    let (sender, receiver) = mpsc::channel();
    let enabled = settings.context_awareness;
    let spawned = std::thread::Builder::new()
        .name("utter-context".into())
        .spawn(move || {
            let own = app.as_ref().is_some_and(|a| a.pid == std::process::id());
            let allowed = app.filter(|_| !own);
            let Some(app) = allowed else {
                let _ = sender.send(ContextRead {
                    password: own.then_some(false),
                    ..ContextRead::default()
                });
                return;
            };
            // Nothing is read, but a password field is still detected, so its words are not
            // sent to a cleanup provider.
            if !enabled {
                let password = context::target(false).and_then(|t| t.secure);
                let _ = sender.send(ContextRead {
                    password,
                    cursor: if password == Some(true) {
                        CursorContext::suppressed()
                    } else {
                        CursorContext::default()
                    },
                    ..ContextRead::default()
                });
                return;
            }
            let field = context::target(false);
            let mut read = read(&app, enabled);
            read.field = field;
            let ask = ask.filter(|_| enabled && read.password == Some(false));
            let Some(ask) = ask else {
                let _ = sender.send(read);
                return;
            };
            let (answer, summary) = mpsc::channel();
            read.summary = Some(summary);
            let cursor = read.cursor.clone();
            // Sent before asking, so the cursor read is not held up by the summary.
            let _ = sender.send(read);
            let window = context::front_window().and_then(|w| w.title);
            if let Some(text) = ask(&app, window.as_deref(), &cursor) {
                let _ = answer.send(text);
            }
        });
    if let Err(error) = spawned {
        tracing::warn!(%error, "no context thread; nothing is read around the cursor");
    }
    receiver
}

/// Reads around the cursor, or, without `around`, only the selection.
fn read(app: &App, around: bool) -> ContextRead {
    let started = Instant::now();
    let bound = if around { CHARACTER_BOUND } else { 0 };
    let field = context::read_around_cursor(app, bound, around, context::READ_BUDGET);
    let read_ms = started.elapsed().as_millis() as i64;
    let cursor = cursor_context(&field);
    tracing::info!(
        how = field.how,
        found = field.found,
        editable = field.editable,
        secure = ?field.secure,
        before_chars = cursor.text_before.chars().count(),
        after_chars = cursor.text_after.chars().count(),
        selected_chars = cursor.selected_text.chars().count(),
        names = cursor.proper_nouns.len(),
        ms = read_ms,
        "context read"
    );
    ContextRead {
        cursor,
        field: None,
        password: field.secure,
        read_ms: Some(read_ms),
        summary: None,
    }
}

/// The cursor context for a field read; empty and marked secure for a password field.
fn cursor_context(field: &FieldText) -> CursorContext {
    if field.secure == Some(true) {
        return CursorContext::suppressed();
    }
    CursorContext {
        text_before: field.before.clone(),
        selected_text: field.selected.clone(),
        text_after: field.after.clone(),
        proper_nouns: proper_noun_filter::candidates(&field.harvested, None),
        is_secure_field: false,
        has_editable_target: field.editable,
    }
}

/// Whether a dictation went into a password field, from the reads at key down and key up: it did
/// when either found one, and did not when one answered and neither found one. `None` when no
/// read answered.
pub fn password(key_down: Option<bool>, key_up: Option<bool>) -> Option<bool> {
    match (key_down, key_up) {
        (Some(true), _) | (_, Some(true)) => Some(true),
        (None, None) => None,
        _ => Some(false),
    }
}

/// Reads the field in front at key up on its own thread.
pub fn start_target() -> Receiver<Option<Target>> {
    let (sender, receiver) = mpsc::channel();
    let spawned = std::thread::Builder::new()
        .name("utter-target".into())
        .spawn(move || {
            let _ = sender.send(context::target(false));
        });
    if let Err(error) = spawned {
        tracing::warn!(%error, "no target thread; the field at key up is not known");
    }
    receiver
}

/// The text around the cursor in `now`, the field about to be pasted into: as `at_key_down` read
/// it, or read again when the dictation began in another field.
pub fn cursor_now(at_key_down: &ContextRead, now: &Target, enabled: bool) -> CursorContext {
    if !enabled || target_change(at_key_down.field.as_ref(), Some(now)).is_none() {
        return at_key_down.cursor.clone();
    }
    tracing::info!(
        "the dictation began in another field; the text around the cursor is read again"
    );
    read(&now.app, true).cursor
}

/// `text` adjusted to join the text around the cursor (spacing, capitalisation), when reading
/// is `enabled`.
pub fn joined(text: &str, cursor: &CursorContext, enabled: bool) -> String {
    if !enabled || cursor.is_secure_field || !cursor.has_surrounding_text() {
        return text.to_owned();
    }
    dictation_join::join(
        text,
        &cursor.text_before,
        &cursor.text_after,
        &cursor.proper_nouns,
    )
}

/// How the target changed between key up and now; `None` when it is the same, or when there was
/// no field at key up (then the paste goes wherever the focus is now).
pub fn target_change(before: Option<&Target>, now: Option<&Target>) -> Option<Change> {
    let before = before?;
    let Some(now) = now else {
        return delivery_target::change(TargetComparison {
            app_same: true,
            window_same: true,
            field_same: false,
            field_found: false,
        });
    };
    let compared = context::compare(before, now);
    delivery_target::change(TargetComparison {
        app_same: compared.app_same,
        window_same: compared.window_same,
        field_same: compared.field_same,
        field_found: true,
    })
}

/// Reads `target` back and judges whether it holds `written`; `attempt` labels the log line.
pub fn read_back(target: &Target, written: &str, attempt: &str) -> DeliveryOutcome {
    let read = context::read_back(target, written);
    let outcome = delivery_readback::judge(
        written,
        read.at_range.as_deref(),
        read.whole_value.as_deref(),
    );
    tracing::info!(
        attempt,
        how = read.how,
        outcome = %outcome.serialized(),
        written_chars = written.chars().count(),
        range_chars = read.at_range.as_ref().map(|t| t.chars().count()),
        value_chars = read.whole_value.as_ref().map(|t| t.chars().count()),
        "read back"
    );
    outcome
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn around(before: &str, after: &str) -> CursorContext {
        CursorContext {
            text_before: before.into(),
            text_after: after.into(),
            has_editable_target: true,
            ..CursorContext::default()
        }
    }

    /// Two reads that did not answer are not a no.
    #[test]
    fn an_unread_field_may_be_a_password_field() {
        assert_eq!(password(None, None), None);
        assert_eq!(password(Some(false), None), Some(false));
        assert_eq!(password(None, Some(false)), Some(false));
        assert_eq!(password(Some(false), Some(true)), Some(true));
        assert_eq!(password(Some(true), None), Some(true));
    }

    #[test]
    fn the_words_join_the_text_around_the_cursor_only_when_reading() {
        let cursor = around("Hello there.", "");
        assert_eq!(joined("see you", &cursor, false), "see you");
        assert_ne!(joined("see you", &cursor, true), "see you");
        assert_eq!(
            joined("see you", &CursorContext::default(), true),
            "see you"
        );
    }

    /// Nothing read around a password field is joined.
    #[test]
    fn a_password_field_is_never_joined() {
        let cursor = CursorContext::suppressed();
        assert_eq!(joined("hunter two", &cursor, true), "hunter two");
    }

    /// No field at key up pastes where the field is now: no change.
    #[test]
    fn no_field_at_key_up_is_no_change() {
        assert_eq!(target_change(None, None), None);
    }

    /// With no app in front nothing is read, and the answer comes at once.
    #[test]
    fn no_app_reads_nothing() {
        let read = start_read(None, &Settings::default(), None)
            .recv_timeout(Duration::from_secs(2))
            .unwrap();
        assert_eq!(read.read_ms, None);
        assert!(!read.cursor.is_secure_field);
        assert!(read.summary.is_none());
    }

    /// Utter itself is never read, or asked about.
    #[test]
    fn utter_itself_is_not_read() {
        let settings = Settings {
            context_awareness: true,
            ..Settings::default()
        };
        let app = App {
            id: Some("dev.utter".into()),
            name: Some("Utter".into()),
            pid: std::process::id(),
        };
        let asked: AskContext = Box::new(|_, _, _| panic!("asked about Utter itself"));
        let read = start_read(Some(app), &settings, Some(asked))
            .recv_timeout(Duration::from_secs(2))
            .unwrap();
        assert_eq!(read.read_ms, None);
        assert!(read.summary.is_none());
    }
}
