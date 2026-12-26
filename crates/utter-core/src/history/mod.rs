//! History's shared logic: the dictation row, search and its spelling folds, retention, the
//! language tag, the edit vector and Insights. The SQLite store lives in the app.

pub mod devanagari_roman;
pub mod edit_vector;
pub mod insights;
pub mod item;
pub mod language_tag;
pub mod retention;
pub mod search;
pub mod spelling_fold;
