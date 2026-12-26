//! The text around the insertion point, read once when a dictation starts.

/// How much text is read either side of the cursor.
pub const CHARACTER_BOUND: usize = 400;

/// The most name candidates kept.
pub const PROPER_NOUN_LIMIT: usize = 15;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
/// The text around the cursor and the names on screen, read for one dictation.
pub struct CursorContext {
    /// Up to `CHARACTER_BOUND` characters immediately before the cursor.
    pub text_before: String,
    /// The current selection, if any.
    pub selected_text: String,
    /// Up to `CHARACTER_BOUND` characters immediately after the cursor.
    pub text_after: String,
    /// Name-like tokens harvested from the visible interface, capped.
    pub proper_nouns: Vec<String>,
    /// The focused element is a password field, so nothing at all was read.
    pub is_secure_field: bool,
    /// There is somewhere for the dictated text to go.
    pub has_editable_target: bool,
}

impl CursorContext {
    /// The context for a focused password field: nothing read.
    pub fn suppressed() -> Self {
        Self {
            is_secure_field: true,
            has_editable_target: true,
            ..Self::default()
        }
    }

    /// Whether anything was actually read from around the cursor.
    pub fn has_surrounding_text(&self) -> bool {
        !self.text_before.is_empty() || !self.text_after.is_empty()
    }
}
