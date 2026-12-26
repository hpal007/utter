//! The dictionary file in the Words export format (`formats/dictionary-export.schema.json`):
//! decoded, encoded byte for byte so the stored file is itself an export, and merged into the
//! dictionary.

use super::entry::{DictionaryEntry, HeardForm, Id, Kind, Snippet, Source};
use crate::pretty_json;
use crate::time;
use crate::unicode_text::canonically_equal;
use serde_json::{Map, Value, json};

/// The format version written; a newer file is refused. Version 2 writes an entry's heard forms;
/// a version 1 file's one `observedSource` still reads.
pub const CURRENT_VERSION: i64 = 2;

/// The whole dictionary, as the export holds it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Document {
    pub version: i64,
    pub entries: Vec<DictionaryEntry>,
    pub snippets: Vec<Snippet>,
}

impl Default for Document {
    fn default() -> Self {
        Self {
            version: CURRENT_VERSION,
            entries: Vec::new(),
            snippets: Vec::new(),
        }
    }
}

/// Why a file cannot be merged.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImportError {
    NotAnExport,
    UnsupportedVersion(i64),
}

impl ImportError {
    /// The message shown for it.
    pub fn message(self) -> String {
        match self {
            Self::NotAnExport => "That file is not a dictionary export.".to_owned(),
            Self::UnsupportedVersion(v) => {
                format!("This export (version {v}) is newer than this build understands.")
            }
        }
    }
}

/// What a merge changed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Merged {
    pub document: Document,
    pub added: usize,
    pub updated: usize,
    /// Entries with no word, replacements with nothing to write, and snippets with no trigger.
    pub skipped: usize,
}

/// The export file for these entries and snippets, at the current version.
pub fn encode(entries: &[DictionaryEntry], snippets: &[Snippet]) -> String {
    let document = json!({
        "version": CURRENT_VERSION,
        "entries": entries.iter().map(entry_value).collect::<Vec<_>>(),
        "snippets": snippets
            .iter()
            .map(|s| json!({"id": s.id.0, "command": s.command, "payload": s.payload}))
            .collect::<Vec<_>>(),
    });
    pretty_json::to_string(&document)
}

/// One entry as the export writes it; absent optional fields are left out.
fn entry_value(entry: &DictionaryEntry) -> Value {
    let mut map = Map::new();
    map.insert("id".into(), json!(entry.id.0));
    map.insert("word".into(), json!(entry.word));
    map.insert(
        "kind".into(),
        json!(match entry.kind {
            Kind::Boost => "boost",
            Kind::Replacement => "replacement",
        }),
    );
    if let Some(write) = &entry.write {
        map.insert("write".into(), json!(write));
    }
    map.insert(
        "source".into(),
        json!(match entry.source {
            Source::Manual => "manual",
            Source::Learned => "learned",
        }),
    );
    map.insert("updatedAt".into(), json!(time::iso8601(entry.updated_at)));
    map.insert("useCount".into(), json!(entry.use_count));
    if let Some(at) = entry.last_used {
        map.insert("lastUsed".into(), json!(time::iso8601(at)));
    }
    if !entry.heard_forms.is_empty() {
        let forms: Vec<Value> = entry
            .heard_forms
            .iter()
            .map(|heard| {
                let mut form = Map::new();
                form.insert("form".into(), json!(heard.form));
                form.insert("count".into(), json!(heard.count));
                if let Some(at) = heard.last_heard {
                    form.insert("lastHeard".into(), json!(time::iso8601(at)));
                }
                Value::Object(form)
            })
            .collect();
        map.insert("heardForms".into(), Value::Array(forms));
    }
    Value::Object(map)
}

/// A file read as an import: every entry and snippet must decode, or the whole file is not an
/// export. `now` (Unix seconds) stands in for an entry's missing `updatedAt`. A newer version is
/// refused.
pub fn decode(text: &str, now: i64) -> Result<Document, ImportError> {
    let (document, _) = parse_document(text, now, false).ok_or(ImportError::NotAnExport)?;
    if document.version > CURRENT_VERSION {
        return Err(ImportError::UnsupportedVersion(document.version));
    }
    Ok(document)
}

/// Utter's own dictionary file read leniently: an entry or snippet that does not decode is
/// skipped and counted, the rest load. `None` when the file is not a dictionary.
pub fn decode_lossy(text: &str, now: i64) -> Option<(Document, usize)> {
    parse_document(text, now, true)
}

/// The document in `text`; with `lossy`, entries and snippets that do not decode are skipped and
/// counted, otherwise any one makes the whole `None`.
fn parse_document(text: &str, now: i64, lossy: bool) -> Option<(Document, usize)> {
    let value: Value = serde_json::from_str(text).ok()?;
    let object = value.as_object()?;
    let version = integer(object.get("version")?)?;
    let mut unreadable = 0;
    let mut entries = Vec::new();
    for item in object.get("entries")?.as_array()? {
        match entry_from(item, now) {
            Some(entry) => entries.push(entry),
            None if lossy => unreadable += 1,
            None => return None,
        }
    }
    let mut snippets = Vec::new();
    for item in object.get("snippets")?.as_array()? {
        match snippet_from(item) {
            Some(snippet) => snippets.push(snippet),
            None if lossy => unreadable += 1,
            None => return None,
        }
    }
    Some((
        Document {
            version,
            entries,
            snippets,
        },
        unreadable,
    ))
}

/// A JSON integer, also written as a whole float (`3.0`).
fn integer(value: &Value) -> Option<i64> {
    value.as_i64().or_else(|| {
        let f = value.as_f64()?;
        (f.fract() == 0.0 && f.abs() < 9.2e18).then_some(f as i64)
    })
}

/// An optional key: missing or null is `Some(None)`, the wrong type `None`.
fn optional<'a, T>(
    object: &'a Map<String, Value>,
    key: &str,
    read: impl Fn(&'a Value) -> Option<T>,
) -> Option<Option<T>> {
    match object.get(key) {
        None | Some(Value::Null) => Some(None),
        Some(value) => read(value).map(Some),
    }
}

/// An ISO 8601 date as Unix seconds.
fn date(value: &Value) -> Option<i64> {
    time::parse_iso8601(value.as_str()?)
}

/// An entry as the export holds it: missing counters are zero, a missing id is left empty
/// for the merge to fill, an old entry's one `observedSource` becomes a heard form.
fn entry_from(value: &Value, now: i64) -> Option<DictionaryEntry> {
    let object = value.as_object()?;
    let id = optional(object, "id", |v| Id::parse_uuid(v.as_str()?))?.unwrap_or_default();
    let word = object.get("word")?.as_str()?.to_owned();
    let kind = match object.get("kind")?.as_str()? {
        "boost" => Kind::Boost,
        "replacement" => Kind::Replacement,
        _ => return None,
    };
    let write = optional(object, "write", |v| v.as_str().map(str::to_owned))?;
    let source = match object.get("source")?.as_str()? {
        "manual" => Source::Manual,
        "learned" => Source::Learned,
        _ => return None,
    };
    let updated_at = optional(object, "updatedAt", date)?.unwrap_or(now);
    let use_count = optional(object, "useCount", integer)?.unwrap_or(0);
    let last_used = optional(object, "lastUsed", date)?;
    let heard_forms = match optional(object, "heardForms", |v| {
        v.as_array()?
            .iter()
            .map(heard_form)
            .collect::<Option<Vec<_>>>()
    })? {
        Some(forms) => forms,
        None => optional(object, "observedSource", |v| v.as_str().map(str::to_owned))?
            .filter(|heard| !heard.is_empty())
            .map(|heard| vec![HeardForm::once(&heard)])
            .unwrap_or_default(),
    };
    Some(DictionaryEntry {
        id,
        word,
        kind,
        write,
        source,
        updated_at,
        use_count,
        last_used,
        heard_forms,
    })
}

fn heard_form(value: &Value) -> Option<HeardForm> {
    let object = value.as_object()?;
    Some(HeardForm {
        form: object.get("form")?.as_str()?.to_owned(),
        count: integer(object.get("count")?)?,
        last_heard: optional(object, "lastHeard", date)?,
    })
}

fn snippet_from(value: &Value) -> Option<Snippet> {
    let object = value.as_object()?;
    Some(Snippet {
        id: Id::parse_uuid(object.get("id")?.as_str()?)?,
        command: object.get("command")?.as_str()?.to_owned(),
        payload: object.get("payload")?.as_str()?.to_owned(),
    })
}

/// `incoming` merged into `current` by normalized word and trigger: new ones added, existing ones
/// updated (edited `now`, heard forms joined by form with the larger count kept), never a
/// duplicate. An incoming id that is missing or already taken gets `new_id()`.
pub fn merge(
    current: &Document,
    incoming: Document,
    mut new_id: impl FnMut() -> Id,
    now: i64,
) -> Result<Merged, ImportError> {
    if incoming.version > CURRENT_VERSION {
        return Err(ImportError::UnsupportedVersion(incoming.version));
    }
    let mut document = current.clone();
    document.version = CURRENT_VERSION;
    let (mut added, mut updated, mut skipped) = (0, 0, 0);

    for mut entry in incoming.entries {
        entry.word = DictionaryEntry::clean(&entry.word);
        entry.write = entry.write.as_deref().map(DictionaryEntry::clean);
        let writes_something = entry.write.as_deref().is_some_and(|w| !w.is_empty());
        if entry.word.is_empty() || (entry.kind == Kind::Replacement && !writes_something) {
            skipped += 1;
            continue;
        }
        let key = entry.normalized_word();
        if let Some(existing) = document
            .entries
            .iter_mut()
            .find(|e| canonically_equal(&e.normalized_word(), &key))
        {
            existing.kind = entry.kind;
            existing.write = entry.write;
            existing.source = entry.source;
            existing.updated_at = now;
            for form in entry.heard_forms {
                let form_key = DictionaryEntry::normalize(&form.form);
                match existing
                    .heard_forms
                    .iter_mut()
                    .find(|h| canonically_equal(&DictionaryEntry::normalize(&h.form), &form_key))
                {
                    Some(mine) => {
                        mine.count = mine.count.max(form.count);
                        mine.last_heard = mine.last_heard.max(form.last_heard);
                    }
                    None => existing.heard_forms.push(form),
                }
            }
            updated += 1;
        } else {
            if entry.id.0.is_empty() || document.entries.iter().any(|e| e.id == entry.id) {
                entry.id = new_id();
            }
            document.entries.push(entry);
            added += 1;
        }
    }
    for mut snippet in incoming.snippets {
        snippet.command = DictionaryEntry::clean(&snippet.command);
        if snippet.command.is_empty() {
            skipped += 1;
            continue;
        }
        let key = DictionaryEntry::normalize(&snippet.command);
        if let Some(existing) = document
            .snippets
            .iter_mut()
            .find(|s| canonically_equal(&DictionaryEntry::normalize(&s.command), &key))
        {
            existing.payload = snippet.payload;
            updated += 1;
        } else {
            if snippet.id.0.is_empty() || document.snippets.iter().any(|s| s.id == snippet.id) {
                snippet.id = new_id();
            }
            document.snippets.push(snippet);
            added += 1;
        }
    }
    Ok(Merged {
        document,
        added,
        updated,
        skipped,
    })
}

/// The boost words, which a general cleanup model is asked to spell as written.
pub fn vocabulary_terms(entries: &[DictionaryEntry]) -> Vec<&str> {
    entries
        .iter()
        .filter(|e| e.kind == Kind::Boost)
        .map(|e| e.word.as_str())
        .collect()
}

/// A comma, semicolon or newline separated list as words; see
/// [`DictionaryEntry::words_from_list`].
pub fn words_from_list(text: &str) -> Vec<String> {
    DictionaryEntry::words_from_list(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(id: &str, word: &str, kind: Kind, write: Option<&str>) -> DictionaryEntry {
        DictionaryEntry::new(
            Id(id.into()),
            word.into(),
            kind,
            write.map(Into::into),
            Source::Manual,
        )
    }

    fn snippet(id: &str, command: &str, payload: &str) -> Snippet {
        Snippet {
            id: Id(id.into()),
            command: command.into(),
            payload: payload.into(),
        }
    }

    #[test]
    fn merge_adds_updates_and_skips() {
        let current = Document {
            version: 2,
            entries: vec![entry("a", "Priya", Kind::Boost, None)],
            snippets: vec![snippet("s", "my email", "old@example.com")],
        };
        let incoming = Document {
            version: 2,
            entries: vec![
                entry("b", "  priya ", Kind::Replacement, Some("Priya")),
                entry("a", "Velmora", Kind::Boost, None),
                entry("c", "   ", Kind::Boost, None),
                entry("d", "pria", Kind::Replacement, Some(" ")),
            ],
            snippets: vec![
                snippet("t", "My  Email", "new@example.com"),
                snippet("u", "sign off", "Thanks,\nAlex"),
            ],
        };
        let mut next = 0;
        let merged = merge(
            &current,
            incoming,
            || {
                next += 1;
                Id(format!("new-{next}"))
            },
            99,
        )
        .expect("version 2");
        assert_eq!((merged.added, merged.updated, merged.skipped), (2, 2, 2));
        let entries = &merged.document.entries;
        assert_eq!(entries[0].kind, Kind::Replacement);
        assert_eq!(entries[0].id, Id("a".into()));
        assert_eq!(entries[0].updated_at, 99);
        assert_eq!(entries[1].word, "Velmora");
        assert_eq!(entries[1].id, Id("new-1".into()), "a taken id is replaced");
        assert_eq!(merged.document.snippets[0].payload, "new@example.com");
        assert_eq!(merged.document.snippets[1].payload, "Thanks,\nAlex");
    }

    /// A word, heard form or snippet spelled with a combining accent merges into the same one
    /// precomposed, by canonical equivalence.
    #[test]
    fn merge_matches_canonically() {
        let mut mine = entry("a", "Café", Kind::Boost, None);
        mine.add_heard_form("kafé", 1);
        let mut theirs = entry("b", "cafe\u{301}", Kind::Boost, None);
        theirs.add_heard_form("kafe\u{301}", 5);
        theirs.heard_forms[0].count = 5;
        let current = Document {
            version: 2,
            entries: vec![mine],
            snippets: vec![snippet("s", "résumé", "old")],
        };
        let incoming = Document {
            version: 2,
            entries: vec![theirs],
            snippets: vec![snippet("t", "re\u{301}sume\u{301}", "new")],
        };
        let merged = merge(&current, incoming, || Id("new".into()), 99).expect("version 2");
        assert_eq!((merged.added, merged.updated), (0, 2));
        assert_eq!(merged.document.entries[0].heard_forms.len(), 1);
        assert_eq!(merged.document.entries[0].heard_forms[0].count, 5);
        assert_eq!(merged.document.snippets[0].payload, "new");
        assert_eq!(words_from_list("café; cafe\u{301}"), ["café"]);
    }

    /// Heard forms are joined by form, the larger count kept.
    #[test]
    fn a_merge_joins_heard_forms() {
        let mut mine = entry("a", "Velmora", Kind::Boost, None);
        mine.heard_forms = vec![HeardForm::once("Velmara")];
        let mut theirs = mine.clone();
        theirs.heard_forms = vec![
            HeardForm {
                form: "velmara".into(),
                count: 3,
                last_heard: Some(5),
            },
            HeardForm::once("Vilmora"),
        ];
        let current = Document {
            entries: vec![mine],
            ..Document::default()
        };
        let incoming = Document {
            entries: vec![theirs],
            ..Document::default()
        };
        let merged = merge(&current, incoming, || Id("x".into()), 0).expect("merge");
        let forms: Vec<(&str, i64, Option<i64>)> = merged.document.entries[0]
            .heard_forms
            .iter()
            .map(|f| (f.form.as_str(), f.count, f.last_heard))
            .collect();
        assert_eq!(forms, [("Velmara", 3, Some(5)), ("Vilmora", 1, None)]);
    }

    #[test]
    fn a_newer_file_is_refused() {
        let incoming = Document {
            version: 3,
            ..Document::default()
        };
        assert_eq!(
            merge(&Document::default(), incoming, || Id("x".into()), 0),
            Err(ImportError::UnsupportedVersion(3))
        );
        assert_eq!(
            decode(r#"{"version":99,"entries":[],"snippets":[]}"#, 0),
            Err(ImportError::UnsupportedVersion(99))
        );
        assert_eq!(decode(r#"{"foo":1}"#, 0), Err(ImportError::NotAnExport));
    }

    /// Entries written before the counters and before heard forms still read.
    #[test]
    fn older_entries_read() {
        let text = r#"{"version":1,"entries":[
            {"id":"3F2504E0-4F89-11D3-9A0C-0305E82C3301","word":"Velmora","kind":"boost",
             "source":"manual","updatedAt":"2026-08-01T00:00:00Z"},
            {"word":"Aysha","kind":"boost","source":"learned","observedSource":"Aisha"},
            {"word":"sig","kind":"replacement","write":null,"source":"manual","useCount":null}],
            "snippets":[]}"#;
        let document = decode(text, 7).expect("version 1");
        let [velmora, aysha, sig] = document.entries.as_slice() else {
            panic!("three entries");
        };
        assert_eq!((velmora.use_count, velmora.last_used), (0, None));
        assert_eq!(velmora.updated_at, 1_785_542_400);
        assert_eq!(aysha.heard_forms, [HeardForm::once("Aisha")]);
        assert_eq!((aysha.id.0.as_str(), aysha.updated_at), ("", 7));
        assert_eq!(sig.write, None);
    }

    /// One unreadable entry does not empty the stored list, where an import refuses the whole
    /// file.
    #[test]
    fn an_unreadable_entry_is_skipped_only_in_the_store() {
        let text = r#"{"version":2,"entries":[
            {"word":"Aysha","kind":"boost","source":"manual"},
            {"word":"Future","kind":"someNewKind","source":"manual"},
            {"word":"sig","kind":"replacement","write":"signature","source":"learned"}],
            "snippets":[]}"#;
        let (document, unreadable) = decode_lossy(text, 0).expect("a dictionary");
        let words: Vec<&str> = document.entries.iter().map(|e| e.word.as_str()).collect();
        assert_eq!((words, unreadable), (vec!["Aysha", "sig"], 1));
        assert_eq!(decode(text, 0), Err(ImportError::NotAnExport));
        assert!(decode_lossy("[]", 0).is_none());
    }

    #[test]
    fn only_boosts_are_vocabulary() {
        let entries = [
            entry("a", "Velmora", Kind::Boost, None),
            entry("b", "pria", Kind::Replacement, Some("Priya")),
        ];
        assert_eq!(vocabulary_terms(&entries), ["Velmora"]);
    }
}
