//! One dictation as History keeps it: the transcript, the cleaned and delivered text, each
//! stage's time and engine, the intent, how much was edited afterwards, and the person's Undo AI
//! Edit and correction.

use super::search::{self, Searchable};

/// One stored dictation.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Item {
    /// A UUID, stable across exports.
    pub id: String,
    /// When the dictation was recorded, in Unix milliseconds.
    pub recorded_ms: i64,
    /// What the speech model wrote.
    pub raw_transcript: String,
    /// The text after cleanup, the dictionary and snippets: what was handed to the paste.
    pub cleaned_text: String,
    /// What the paste delivered; `None` when nothing reached the app.
    pub delivered_text: Option<String>,
    /// Why the dictation did not complete; `None` when it did.
    pub failure_reason: Option<String>,
    pub transcription_ms: Option<i64>,
    /// What produced the transcript (`models::engine_label`).
    pub transcription_engine: Option<String>,
    pub cleanup_ms: Option<i64>,
    /// What produced the cleaned text.
    pub cleanup_engine: Option<String>,
    pub delivery_ms: Option<i64>,
    /// BCP-47 language and where it came from (`language_tag`).
    pub language: Option<String>,
    pub language_source: Option<String>,
    /// The recording's file name in History's audio folder; `None` when none was saved.
    pub audio_file: Option<String>,
    /// The name of the app the text went to.
    pub app: Option<String>,
    /// That app's identifier: its bundle identifier on macOS, its lower-cased executable name on
    /// Windows.
    pub bundle_id: Option<String>,
    /// How long reading the text around the cursor took.
    pub context_ms: Option<i64>,
    /// How delivery ended (`DeliveryOutcome::serialized`); `None` before it was known.
    pub delivery_outcome: Option<String>,
    /// What the session was for.
    pub intent: Intent,
    /// The transform that made this row.
    pub transform_name: Option<String>,
    /// The text a Rewrite or a transform was given.
    pub selected_text: Option<String>,
    /// How long the speech lasted, in milliseconds; `None` without a recording.
    pub duration_ms: Option<i64>,
    /// How much was edited after delivery (`EditVector::serialized`); `None` when the field was
    /// never read again.
    pub edit_vector: Option<String>,
    /// The person chose Undo AI Edit: History shows and copies the raw transcript.
    pub final_text_is_raw: bool,
    /// The person's own correction of the row; `None` until made.
    pub corrected_text: Option<String>,
    /// The Cursor Context summary sent with the cleanup; `None` when none was.
    pub context_summary: Option<String>,
}

/// What a session was for. Only dictations are made now; Rewrite and transform rows are older
/// rows still read back.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Intent {
    #[default]
    Dictation,
    /// Rewrite, started by selected text alone.
    CommandAutomatic,
    /// Rewrite, started with its modifier held.
    CommandManual,
    Transform,
}

impl Intent {
    /// The stored name.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Dictation => "dictation",
            Self::CommandAutomatic => "command:automatic",
            Self::CommandManual => "command:manual",
            Self::Transform => "transform",
        }
    }

    /// The intent a stored name stands for; anything else is a dictation.
    pub fn from_name(name: &str) -> Self {
        match name {
            "command:automatic" => Self::CommandAutomatic,
            "command:manual" => Self::CommandManual,
            "transform" => Self::Transform,
            _ => Self::Dictation,
        }
    }

    /// The training export's `kind`.
    pub fn kind(self) -> &'static str {
        match self {
            Self::Dictation => "dictation",
            Self::CommandAutomatic | Self::CommandManual => "rewrite",
            Self::Transform => "transform",
        }
    }

    /// Whether this was a Rewrite, started either way.
    pub fn is_rewrite(self) -> bool {
        matches!(self, Self::CommandAutomatic | Self::CommandManual)
    }
}

impl Item {
    /// Whether the dictation did not complete.
    pub fn failed(&self) -> bool {
        self.failure_reason.is_some()
    }

    /// The text History shows: the raw transcript after Undo AI Edit, else the cleaned text.
    pub fn final_text(&self) -> &str {
        if self.final_text_is_raw {
            &self.raw_transcript
        } else {
            &self.cleaned_text
        }
    }

    /// Whether cleanup changed the words.
    pub fn cleanup_changed_text(&self) -> bool {
        self.raw_transcript != self.cleaned_text
    }

    /// Words in the text History shows.
    pub fn word_count(&self) -> usize {
        crate::unicode_text::split_on_whitespace(self.final_text()).len()
    }

    /// The recorded stages added up, end to end; `None` when none was timed.
    pub fn total_ms(&self) -> Option<i64> {
        let stages = [
            self.context_ms,
            self.transcription_ms,
            self.cleanup_ms,
            self.delivery_ms,
        ];
        let recorded: Vec<i64> = stages.into_iter().flatten().collect();
        (!recorded.is_empty()).then(|| recorded.iter().sum())
    }
}

/// A failure as History stores and exports it: "Error: " and the reason; a reason already in that
/// form stays as it is.
pub fn failure_status(reason: &str) -> String {
    if reason.starts_with("Error:") {
        reason.to_owned()
    } else {
        format!("Error: {reason}")
    }
}

/// An item with its search text, folded once when it is loaded.
#[derive(Debug, Clone)]
pub struct Row {
    pub item: Item,
    haystack: String,
}

impl Row {
    /// Wraps `item`, folding its search text.
    pub fn new(item: Item) -> Self {
        let haystack = search::haystack(&item.raw_transcript, &item.cleaned_text);
        Self { item, haystack }
    }
}

impl Searchable for Row {
    fn id(&self) -> &str {
        &self.item.id
    }
    fn raw(&self) -> &str {
        &self.item.raw_transcript
    }
    fn cleaned(&self) -> &str {
        &self.item.cleaned_text
    }
    fn haystack(&self) -> &str {
        &self.haystack
    }
}
