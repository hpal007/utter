//! Search over History in three tiers, the first with any match winning: the words as typed
//! (case and diacritics folded), then spellings collapsed, then the sounds-like key. Devanagari
//! rows match a Roman query through the folds.

use super::spelling_fold;
use crate::unicode_text;
use std::collections::{HashMap, HashSet};

/// What search reads of a row.
pub trait Searchable {
    /// Stable across loads, for the fold cache.
    fn id(&self) -> &str;
    /// The raw transcript.
    fn raw(&self) -> &str;
    /// The cleaned text.
    fn cleaned(&self) -> &str;
    /// `haystack(raw, cleaned)`, made once when the row is loaded.
    fn haystack(&self) -> &str;
}

/// A row's transcript and cleaned text, folded for the first tier.
pub fn haystack(raw: &str, cleaned: &str) -> String {
    unicode_text::fold(&format!("{raw}\n{cleaned}"))
}

/// Each row's two folds, made the first time a search reaches them and kept while the row's
/// text is unchanged.
#[derive(Debug, Default)]
pub struct SpellingIndex {
    folds: HashMap<String, Folds>,
}

/// One row's cached folds.
#[derive(Debug)]
struct Folds {
    /// The haystack these folds were made from, to spot a changed row.
    source: String,
    collapsed: String,
    phonetic: Option<String>,
}

impl SpellingIndex {
    /// The row's collapsed fold, made or refreshed when needed.
    fn collapsed(&mut self, item: &impl Searchable) -> &str {
        let fresh = self
            .folds
            .get(item.id())
            .is_some_and(|f| f.source == item.haystack());
        if !fresh {
            let collapsed = spelling_fold::collapse(&format!("{}\n{}", item.raw(), item.cleaned()));
            self.folds.insert(
                item.id().to_owned(),
                Folds {
                    source: item.haystack().to_owned(),
                    collapsed,
                    phonetic: None,
                },
            );
        }
        &self.folds[item.id()].collapsed
    }

    /// The row's sounds-like key with a space at each end, for whole-word matching.
    fn phonetic(&mut self, item: &impl Searchable) -> &str {
        let collapsed = self.collapsed(item).to_owned();
        let folds = self
            .folds
            .get_mut(item.id())
            .expect("collapsed() stored the row");
        folds.phonetic.get_or_insert_with(|| {
            format!(" {} ", spelling_fold::phonetic_of_collapsed(&collapsed))
        })
    }

    /// Drops rows History no longer holds, once they outnumber the ones it does.
    fn prune<T: Searchable>(&mut self, keeping: &[T]) {
        if self.folds.len() <= 2 * keeping.len() {
            return;
        }
        let ids: HashSet<&str> = keeping.iter().map(Searchable::id).collect();
        self.folds.retain(|id, _| ids.contains(id.as_str()));
    }
}

/// The rows `query` finds, in their order; every row for an empty query.
pub fn filter<'a, T: Searchable>(
    items: &'a [T],
    query: &str,
    index: &mut SpellingIndex,
) -> Vec<&'a T> {
    let trimmed = unicode_text::trim_whitespaces_and_newlines(query);
    let exact = unicode_text::fold(trimmed);
    if exact.is_empty() {
        return items.iter().collect();
    }
    let found: Vec<&T> = items
        .iter()
        .filter(|item| unicode_text::contains(item.haystack(), &exact))
        .collect();
    if !found.is_empty() {
        return found;
    }

    index.prune(items);
    let collapsed = spelling_fold::collapse(trimmed);
    if !collapsed.is_empty() {
        let near: Vec<&T> = items
            .iter()
            .filter(|item| unicode_text::contains(index.collapsed(*item), &collapsed))
            .collect();
        if !near.is_empty() {
            return near;
        }
    }

    // A one-letter word of the key is shared by "the" and "to", so it would match nearly every row.
    let key = spelling_fold::phonetic_of_collapsed(&collapsed);
    let words: Vec<&str> = key.split(' ').filter(|w| !w.is_empty()).collect();
    if words.is_empty() || words.iter().any(|w| unicode_text::character_count(w) < 2) {
        return Vec::new();
    }
    let needle = format!(" {key} ");
    items
        .iter()
        .filter(|item| unicode_text::contains(index.phonetic(*item), &needle))
        .collect()
}
