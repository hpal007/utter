//! The person's Words: dictionary entries and snippets, the export file, replacements, snippet
//! expansion, the Words search, the hotwords sent to the speech model, correction learning and
//! word correction.

pub mod bias_budget;
pub mod correction_learner;
pub mod correction_observation;
pub mod correction_watch;
mod entry;
pub mod export;
pub mod forgotten_words;
pub mod hotwords;
pub mod learning;
pub mod pending_corrections;
pub mod replacements;
pub mod snippet_expansion;
mod whole_word;
pub mod word_correction;
pub mod words_search;

pub use entry::{DictionaryEntry, HeardForm, Id, Kind, Snippet, Source};
pub use whole_word::WholeWord;
