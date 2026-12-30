//! Reading and writing `settings.toml`. Each field is read on its own, so one invalid value
//! falls back to its default without losing the rest; writes go through toml_edit, so the
//! person's comments and order are kept.
//!
//! Keys and enum values are snake_case, as [`Settings`] serializes.

use super::{Settings, Shortcut, allowed};
use serde::Deserialize;
use serde::de::{self, Deserializer, Visitor};
use serde_json::{Map, Value};
use std::fmt;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};
use toml_edit::{DocumentMut, InlineTable, Item, Table};
use utter_core::shortcuts::binding::{Binding, Os};
use utter_core::shortcuts::{key_names, session};

/// The settings file, in the app's config folder.
pub const FILE_NAME: &str = "settings.toml";

/// The first lines of a new file.
const HEADER: &str = "# Utter's settings. Edit by hand or with `utter config set <key> <value>`;\n\
# a running Utter picks up a saved change. Only settings changed from their\n\
# defaults are listed; `utter config get` lists them all. A value that does not\n\
# read is logged and its default used; `utter status` shows it.\n\n";

/// Settings of removed features. Read without a problem, and dropped from the file at its next
/// write.
const RETIRED: &[&str] = &[
    "setup_done",
    "debug_mode",
    "show_tray_icon",
    "show_in_dock",
    "rewrite",
    "rewrite_style",
    "rewrite_modifier",
    "transforms",
    "transforms_seeded",
    "auto_transform",
    "streaming_insertion",
    "live_preview",
    "center_words",
    "center_words_size",
    "center_words_lines",
    "overlay_always_visible",
    "pill_opens",
    "capture_shortcut",
    "paste_again_shortcut",
    "see_changes_shortcut",
    "capture_enabled",
    "capture_destination",
    "obsidian_vault",
    "apple_notes_folder",
    "apple_notes_title_format",
    // The `utter` screen in a terminal, replaced by the window.
    "terminal",
    "meeting_terminal",
    "meeting_opens_terminal",
    "use_window",
    // The overlay's eight named spots, replaced by `overlay_place` where it was dropped.
    "overlay_position",
    "blocked_apps",
    "custom_cleanup_prompt",
    "custom_cleanup_prompt_date",
    "custom_context_prompt",
    "custom_context_prompt_date",
    // The greys' tint, which no style read.
    "tint",
    // The pill at rest: nothing shows while nothing goes on.
    "resting_pill",
    // The overlay's screen, now always the one under the pointer.
    "overlay_display",
    // A debug copy of each dictation, which nothing read; History keeps its own audio.
    "keep_recordings",
];

/// Shortcut roles of removed features, read and dropped as `RETIRED` keys are.
const RETIRED_ROLES: &[&str] = &["paste_again", "see_changes", "capture"];

/// Renamed settings, as (old, new). The old key is read when the new one is absent, accepted by
/// `utter config`, and written under the new name at the file's next write.
const RENAMED: &[(&str, &str)] = &[("cleanup_model_file", "cleanup_model")];

/// The added cleanup models, an array of tables (`[[cleanup_models]]`) that Settings → AI & Models
/// manages: written with the rest, but not a key `utter config` lists or takes.
pub const CLEANUP_MODELS: &str = "cleanup_models";

/// The table the shortcut roles are written under, by key name.
const SHORTCUTS: &str = "shortcuts";

/// Each role's key under `[shortcuts]`, and the field it fills.
const ROLES: [(&str, &str); 3] = [
    ("hold", "hold_shortcut"),
    ("toggle", "toggle_shortcut"),
    ("note", "note_shortcut"),
];

/// The OS whose key names the file uses.
fn this_os() -> Os {
    if cfg!(windows) { Os::Windows } else { Os::Mac }
}

/// A setting that did not read or was not used, and why.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Problem {
    /// The file's key; `None` for the file as a whole.
    pub key: Option<String>,
    pub message: String,
}

impl Problem {
    pub fn new(key: Option<&str>, message: impl Into<String>) -> Self {
        Self {
            key: key.map(str::to_owned),
            message: message.into(),
        }
    }

    /// The problem as text; for a whole-file problem, followed by `outcome` (what the reader
    /// uses instead).
    pub fn with_outcome(&self, outcome: &str) -> String {
        match self.key {
            Some(_) => self.to_string(),
            None => format!("{self}; {outcome}"),
        }
    }
}

impl fmt::Display for Problem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.key {
            Some(key) => write!(f, "{key}: {}", self.message),
            None => f.write_str(&self.message),
        }
    }
}

/// The result of reading the file. A setting named in `problems` has its default in `settings`.
#[derive(Debug, Clone)]
pub struct Reading {
    pub settings: Settings,
    pub problems: Vec<Problem>,
    /// Whether an invalid value would be replaced by the next write, so the file must be copied
    /// aside first. An unknown key is a problem but not lossy: writes leave it as it is.
    pub lossy: bool,
}

impl Reading {
    /// The settings, with each invalid one taken from `old` instead of its default (for an
    /// edit of a file already in use). A `[shortcuts]` that is not a table keeps every role.
    pub fn keeping_unread(&self, old: &Settings) -> Settings {
        if self.problems.iter().any(|p| p.key.is_none()) {
            return old.clone();
        }
        self.problems
            .iter()
            .filter_map(|p| p.key.as_deref())
            .flat_map(|key| {
                let under = format!("{key}.");
                setting_keys().filter(move |k| k == key || k.starts_with(&under))
            })
            .fold(self.settings.clone(), |settings, key| {
                with_field_of(&settings, old, &key)
            })
    }

    /// With no file there is nothing to report: the defaults.
    fn no_file() -> Self {
        Self {
            settings: Settings::default(),
            problems: Vec::new(),
            lossy: false,
        }
    }

    fn defaults(problem: Problem) -> Self {
        Self {
            settings: Settings::default(),
            problems: vec![problem],
            lossy: true,
        }
    }
}

/// The [`Settings`] field names in declaration order, as serde reports them.
pub fn field_names() -> &'static [&'static str] {
    static NAMES: std::sync::OnceLock<&'static [&'static str]> = std::sync::OnceLock::new();
    NAMES.get_or_init(|| {
        let mut names: &'static [&'static str] = &[];
        let _ = Settings::deserialize(FieldNames(&mut names));
        names
    })
}

/// The file's top-level keys, in the order a new file lists them; the shortcut fields share
/// the one `shortcuts` table.
pub fn file_keys() -> impl Iterator<Item = String> {
    let mut keys: Vec<String> = Vec::new();
    for name in field_names() {
        let key = if ROLES.iter().any(|(_, field)| field == name) {
            SHORTCUTS.to_owned()
        } else {
            (*name).to_owned()
        };
        if !keys.contains(&key) {
            keys.push(key);
        }
    }
    keys.into_iter()
}

/// Every setting's key, with each role as `shortcuts.<role>` (what `utter config` takes).
pub fn setting_keys() -> impl Iterator<Item = String> {
    file_keys().flat_map(|key| {
        if key == SHORTCUTS {
            ROLES
                .iter()
                .map(|(role, _)| format!("{SHORTCUTS}.{role}"))
                .collect()
        } else {
            vec![key]
        }
    })
}

/// The keys `utter config` lists and takes: [`setting_keys`] less [`CLEANUP_MODELS`].
pub fn config_keys() -> impl Iterator<Item = String> {
    setting_keys().filter(|key| key != CLEANUP_MODELS)
}

/// Normalizes a key typed for `utter config`: a setting's key, an old renamed key, or a role
/// alone (`hold`) or by its field (`hold_shortcut`) for `shortcuts.<role>`.
pub fn setting_key(key: &str) -> Option<String> {
    if let Some((_, new)) = RENAMED.iter().find(|(old, _)| key == *old) {
        return Some((*new).to_owned());
    }
    if let Some((role, _)) = ROLES
        .iter()
        .find(|(role, field)| key == *role || key == *field)
    {
        return Some(format!("{SHORTCUTS}.{role}"));
    }
    config_keys().find(|k| k == key)
}

/// The file key of a settings field (`hold_shortcut` → `shortcuts.hold`).
fn file_key_of(field: &str) -> String {
    match ROLES.iter().find(|(_, f)| *f == field) {
        Some((role, _)) => format!("{SHORTCUTS}.{role}"),
        None => field.to_owned(),
    }
}

/// The value at a setting's key, `shortcuts.hold` reaching into the table.
pub fn form_get<'a>(form: &'a Map<String, Value>, key: &str) -> Option<&'a Value> {
    match key.split_once('.') {
        Some((table, key)) => form.get(table)?.get(key),
        None => form.get(key),
    }
}

/// Sets or removes the value at a setting's key; an emptied table goes too.
fn form_set(form: &mut Map<String, Value>, key: &str, value: Option<Value>) {
    let Some((table, key)) = key.split_once('.') else {
        match value {
            Some(value) => form.insert(key.to_owned(), value),
            None => form.remove(key),
        };
        return;
    };
    let entry = form
        .entry(table.to_owned())
        .or_insert_with(|| Value::Object(Map::new()));
    if !entry.is_object() {
        *entry = Value::Object(Map::new());
    }
    if let Value::Object(inner) = entry {
        match value {
            Some(value) => inner.insert(key.to_owned(), value),
            None => inner.remove(key),
        };
        if inner.is_empty() {
            form.remove(table);
        }
    }
}

/// A deserializer that only records the field names a struct asks for.
struct FieldNames<'a>(&'a mut &'static [&'static str]);

impl<'de> Deserializer<'de> for FieldNames<'_> {
    type Error = de::value::Error;

    fn deserialize_struct<V: Visitor<'de>>(
        self,
        _name: &'static str,
        fields: &'static [&'static str],
        _visitor: V,
    ) -> Result<V::Value, Self::Error> {
        *self.0 = fields;
        Err(de::Error::custom("field names noted"))
    }

    fn deserialize_any<V: Visitor<'de>>(self, _visitor: V) -> Result<V::Value, Self::Error> {
        Err(de::Error::custom("not a struct"))
    }

    serde::forward_to_deserialize_any! {
        bool i8 i16 i32 i64 i128 u8 u16 u32 u64 u128 f32 f64 char str string bytes byte_buf
        option unit unit_struct newtype_struct seq tuple tuple_struct map enum identifier
        ignored_any
    }
}

/// `value` with its null members left out, at every depth.
fn without_nulls(value: Value) -> Value {
    match value {
        Value::Object(map) => Value::Object(
            map.into_iter()
                .filter(|(_, v)| !v.is_null())
                .map(|(k, v)| (k, without_nulls(v)))
                .collect(),
        ),
        Value::Array(items) => Value::Array(items.into_iter().map(without_nulls).collect()),
        other => other,
    }
}

/// The settings in the file's form: no empty optional values, and shortcuts by key name under
/// `[shortcuts]` (key codes where no name represents the binding exactly).
pub fn to_file_form(settings: &Settings) -> Map<String, Value> {
    let Ok(Value::Object(mut map)) = serde_json::to_value(settings).map(without_nulls) else {
        return Map::new();
    };
    let mut shortcuts = Map::new();
    for (role, field) in ROLES {
        let Some(stored) = map.remove(field) else {
            continue;
        };
        let named = serde_json::from_value::<Shortcut>(stored.clone())
            .ok()
            .and_then(|shortcut| key_names::name(&Binding::from(&shortcut), this_os()));
        shortcuts.insert(role.to_owned(), named.map_or(stored, Value::String));
    }
    if !shortcuts.is_empty() {
        map.insert(SHORTCUTS.to_owned(), Value::Object(shortcuts));
    }
    map
}

/// A shortcut in the file's key-code form (`{ key_code = 61, …, kind = "modifier_key" }`).
fn shortcut_form(shortcut: &Shortcut) -> Value {
    serde_json::to_value(shortcut).map_or(Value::Null, without_nulls)
}

/// The file's form with `[shortcuts]` turned back into the fields [`Settings`] reads, plus the
/// problems found and whether any value would be lost at the next write. An unknown role is
/// left in the file as it is, like an unknown setting.
fn from_file_form(mut map: Map<String, Value>) -> (Map<String, Value>, Vec<Problem>, bool) {
    let mut problems = Vec::new();
    let mut lossy = false;
    match map.remove(SHORTCUTS) {
        None => {}
        Some(Value::Object(roles)) => {
            for (role, value) in roles {
                let key = format!("{SHORTCUTS}.{role}");
                if RETIRED_ROLES.contains(&role.as_str()) {
                    continue;
                }
                let Some((_, field)) = ROLES.iter().find(|(r, _)| *r == role) else {
                    problems.push(Problem::new(
                        Some(&key),
                        "not a shortcut role; left as it is",
                    ));
                    continue;
                };
                match value {
                    Value::String(text) => match key_names::parse(&text) {
                        Ok(binding) => {
                            map.insert(
                                (*field).to_owned(),
                                shortcut_form(&Shortcut::from(&binding)),
                            );
                        }
                        Err(why) => {
                            problems.push(Problem::new(Some(&key), why));
                            lossy = true;
                        }
                    },
                    other => {
                        map.insert((*field).to_owned(), other);
                    }
                }
            }
        }
        Some(_) => {
            problems.push(Problem::new(
                Some(SHORTCUTS),
                "must be a table of key names (`[shortcuts]`, `hold = \"Right Option\"`)",
            ));
            lossy = true;
        }
    }
    (map, problems, lossy)
}

/// Reads settings from a file-form map.
fn read_form(form: Map<String, Value>) -> Reading {
    let (stored, problems, lossy) = from_file_form(form);
    let mut reading = read_fields(stored);
    reading.lossy |= lossy;
    if !problems.is_empty() {
        let mut all = problems;
        all.append(&mut reading.problems);
        reading.problems = all;
    }
    reading
}

/// Reads settings from `stored`, each field on its own so an invalid value falls back to its
/// default without affecting the others.
fn read_fields(mut stored: Map<String, Value>) -> Reading {
    for (old, new) in RENAMED {
        if let Some(value) = stored.remove(*old) {
            stored.entry(*new).or_insert(value);
        }
    }
    let Ok(Value::Object(defaults)) = serde_json::to_value(Settings::default()) else {
        return Reading::defaults(Problem::new(None, "the defaults do not serialize"));
    };
    let mut merged = defaults.clone();
    let mut problems = Vec::new();
    let mut lossy = false;
    for (key, value) in stored {
        if RETIRED.contains(&key.as_str()) {
            continue;
        }
        if !defaults.contains_key(&key) {
            problems.push(Problem::new(
                Some(&file_key_of(&key)),
                "not a setting; left as it is",
            ));
            continue;
        }
        let mut alone = defaults.clone();
        alone.insert(key.clone(), value.clone());
        match serde_json::from_value::<Settings>(Value::Object(alone)) {
            Ok(_) => {
                merged.insert(key, value);
            }
            Err(error) => {
                problems.push(Problem::new(Some(&file_key_of(&key)), error.to_string()));
                lossy = true;
            }
        }
    }
    let mut settings = match serde_json::from_value::<Settings>(Value::Object(merged)) {
        Ok(settings) => settings,
        Err(error) => {
            return Reading::defaults(Problem::new(None, error.to_string()));
        }
    };
    // A number outside what is offered runs as the nearest step, or the default limit, and is
    // reported like an invalid value.
    let delay = session::clamp_start_delay(settings.start_delay_ms);
    if delay != settings.start_delay_ms {
        let stored = settings.start_delay_ms;
        problems.push(Problem::new(
            Some("start_delay_ms"),
            format!("{stored} is not offered"),
        ));
        settings.start_delay_ms = delay;
    }
    let limit = session::recording_limit_minutes(settings.recording_limit_minutes);
    if limit != settings.recording_limit_minutes {
        let stored = settings.recording_limit_minutes;
        problems.push(Problem::new(
            Some("recording_limit_minutes"),
            format!("{stored} is not offered"),
        ));
        settings.recording_limit_minutes = limit;
    }
    // A model id goes to `claude --model` as one argument: nothing that reads as a flag or
    // holds a space.
    if !is_model_id(&settings.claude_plan_model) {
        problems.push(Problem::new(
            Some("claude_plan_model"),
            format!("\"{}\" is not a model id", settings.claude_plan_model),
        ));
        settings.claude_plan_model = super::CLAUDE_PLAN_MODEL.into();
        lossy = true;
    }
    Reading {
        settings,
        problems,
        lossy,
    }
}

/// Whether `text` reads as a model id: letters, digits and `-._:/@[]`, not starting with `-`.
fn is_model_id(text: &str) -> bool {
    !text.is_empty()
        && !text.starts_with('-')
        && text
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "-._:/@[]".contains(c))
}

/// Reads settings from `settings.toml` text.
pub fn read_toml(text: &str) -> Reading {
    let table = match toml::from_str::<toml::Table>(text) {
        Ok(table) => table,
        Err(error) => {
            return Reading::defaults(Problem::new(
                None,
                format!("{FILE_NAME} does not read ({})", error.message()),
            ));
        }
    };
    match serde_json::to_value(table) {
        Ok(Value::Object(map)) => read_form(map),
        _ => Reading::defaults(Problem::new(None, format!("{FILE_NAME} does not read"))),
    }
}

/// Converts one file-form value to TOML.
fn toml_value(value: &Value) -> toml_edit::Value {
    match value {
        Value::Bool(b) => (*b).into(),
        Value::Number(n) => match n.as_i64() {
            Some(i) => i.into(),
            None => n.as_f64().unwrap_or_default().into(),
        },
        Value::String(s) => s.as_str().into(),
        Value::Array(items) => toml_edit::Value::Array(items.iter().map(toml_value).collect()),
        Value::Object(map) => toml_edit::Value::InlineTable(
            map.iter()
                .filter(|(_, v)| !v.is_null())
                .map(|(k, v)| (k.as_str(), toml_value(v)))
                .collect::<InlineTable>(),
        ),
        // Nulls are left out before this; an empty string is the nearest TOML has.
        Value::Null => "".into(),
    }
}

/// One setting as a TOML item: a table (`[shortcuts]`), an array of tables
/// (`[[cleanup_models]]`) or a value.
fn toml_item(key: &str, value: &Value) -> Item {
    if key == CLEANUP_MODELS
        && let Value::Array(items) = value
    {
        let mut tables = toml_edit::ArrayOfTables::new();
        for item in items {
            let mut table = Table::new();
            if let Value::Object(map) = item {
                for (k, v) in map.iter().filter(|(_, v)| !v.is_null()) {
                    table.insert(k, Item::Value(toml_value(v)));
                }
            }
            tables.push(table);
        }
        return Item::ArrayOfTables(tables);
    }
    if key == SHORTCUTS
        && let Value::Object(map) = value
    {
        let mut table = Table::new();
        for (k, v) in map {
            table.insert(k, Item::Value(toml_value(v)));
        }
        return Item::Table(table);
    }
    Item::Value(toml_value(value))
}

/// `text` (the current file, possibly empty) with `settings` written into it. Only differing
/// values change; comments, order and unknown keys stay. Retired keys go.
pub fn merged_text(text: &str, settings: &Settings) -> String {
    let parsed = text.parse::<DocumentMut>().ok();
    let fresh = parsed.is_none() || text.trim().is_empty();
    let mut doc = parsed.unwrap_or_default();
    if fresh {
        doc = DocumentMut::new();
        doc.decor_mut().set_prefix(HEADER);
    }
    for key in RETIRED {
        doc.remove(key);
    }
    if let Some(Item::Table(table)) = doc.get_mut(SHORTCUTS) {
        for role in RETIRED_ROLES {
            table.remove(role);
        }
    }
    // A renamed key keeps the comments above it.
    for (old, new) in RENAMED {
        if let Some((key, item)) = doc.as_table_mut().remove_entry(old)
            && !doc.contains_key(new)
        {
            let renamed = toml_edit::Key::new(*new).with_leaf_decor(key.leaf_decor().clone());
            doc.as_table_mut().insert_formatted(&renamed, item);
        }
    }
    // Older files have the shortcuts at the top (`hold_shortcut = { … }`); they go under
    // `[shortcuts]`.
    for (_, field) in ROLES {
        doc.remove(field);
    }
    let current = match toml::from_str::<toml::Table>(&doc.to_string())
        .ok()
        .map(serde_json::to_value)
    {
        Some(Ok(Value::Object(map))) => map,
        _ => Map::new(),
    };
    let wanted = to_file_form(settings);
    let defaults = to_file_form(&Settings::default());
    for key in file_keys() {
        let (want, have) = (wanted.get(&key), current.get(&key));
        // `[shortcuts]` is merged role by role, so its comments stay too.
        // With no shortcut left to write, only the roles go: a key that is not a role stays.
        if key == SHORTCUTS
            && let Some(Item::Table(table)) = doc.get_mut(&key)
            && let Some(want) = want.map_or(Some(Map::new()), |want| want.as_object().cloned())
        {
            let have = have.and_then(Value::as_object).cloned().unwrap_or_default();
            for (role, _) in ROLES {
                merge_value(table, role, want.get(role), have.get(role), None);
            }
            if table.is_empty() {
                doc.remove(&key);
            }
            continue;
        }
        merge_value(doc.as_table_mut(), &key, want, have, defaults.get(&key));
    }
    doc.to_string()
}

/// Sets `key` in `table` to `want`, unless it already holds it (or is absent and `want` is the
/// default).
fn merge_value(
    table: &mut Table,
    key: &str,
    want: Option<&Value>,
    have: Option<&Value>,
    default: Option<&Value>,
) {
    if have == want || (have.is_none() && want == default) {
        return;
    }
    let Some(want) = want else {
        table.remove(key);
        return;
    };
    let mut item = toml_item(key, want);
    match table.get_mut(key) {
        // In place, so the key keeps the comments above it; the value keeps the one after it.
        Some(old) => {
            if let (Some(was), Some(new)) = (old.as_value(), item.as_value_mut()) {
                *new.decor_mut() = was.decor().clone();
            }
            *old = item;
        }
        None => {
            table.insert(key, item);
        }
    }
}

/// Every setting with its value as the file writes it and, after `#`, what it accepts; a
/// setting with no value is a comment saying so. Still valid TOML, with `[shortcuts]` last
/// (`utter config get`). Within `columns`, a long note wraps onto comment lines of its own.
pub fn described_text(settings: &Settings, columns: Option<usize>) -> String {
    let form = to_file_form(settings);
    let mut top: Vec<(String, String)> = Vec::new();
    let mut shortcuts: Vec<(String, String)> = Vec::new();
    for key in file_keys().filter(|key| key != CLEANUP_MODELS) {
        if key == SHORTCUTS {
            for (role, _) in ROLES {
                let full = format!("{SHORTCUTS}.{role}");
                shortcuts.push(described(role, form_get(&form, &full), &full));
            }
            continue;
        }
        top.push(described(&key, form.get(&key), &key));
    }
    let mut text = aligned(&top, columns);
    text.push_str(&format!("\n[{SHORTCUTS}]\n"));
    text.push_str(&aligned(&shortcuts, columns));
    text
}

/// One setting's line and note: `name = value` and what it accepts, or a comment for no value.
fn described(name: &str, value: Option<&Value>, key: &str) -> (String, String) {
    let takes = allowed::allowed(key)
        .map(|a| a.to_string())
        .unwrap_or_default();
    match value {
        Some(value) => (
            format!("{name} = {}", toml_value(value).to_string().trim()),
            takes,
        ),
        None => (format!("# {name} is not set"), takes),
    }
}

/// The narrowest room for a note on a line; with less room after its setting, the note moves
/// to the lines below.
const NOTE_MIN_WIDTH: usize = 30;

/// The lines with their notes after `#`, aligned in one column (at most 40 in). Within
/// `columns`, a note longer than its room wraps onto comment lines below. When a long setting
/// leaves too little room, the note starts on the next line, in the column, or two spaces in
/// when the column leaves too little room too.
fn aligned(lines: &[(String, String)], columns: Option<usize>) -> String {
    let width = lines
        .iter()
        .map(|(line, _)| line.chars().count())
        .filter(|&count| count <= 40)
        .max()
        .unwrap_or(0);
    let mut text = String::new();
    for (line, note) in lines {
        let Some(columns) = columns.filter(|_| !note.is_empty()) else {
            text.push_str(&match note.is_empty() {
                true => format!("{line}\n"),
                false => format!("{line:<width$}  # {note}\n"),
            });
            continue;
        };
        // Where the `#` goes: two after the column, or after a setting longer than it.
        let room = |at: usize| columns.saturating_sub(at + 2);
        let after = width.max(line.chars().count()) + 2;
        let (at, under) = if room(after) >= NOTE_MIN_WIDTH {
            (after, false)
        } else if room(width + 2) >= NOTE_MIN_WIDTH {
            (width + 2, true)
        } else {
            (2, true)
        };
        let rows = note_rows(note, room(at).max(NOTE_MIN_WIDTH));
        if under {
            text.push_str(&format!("{line}\n"));
        }
        for (index, row) in rows.iter().enumerate() {
            let setting = if index == 0 && !under {
                line.as_str()
            } else {
                ""
            };
            text.push_str(&format!("{setting:<0$}  # {row}\n", at - 2));
        }
    }
    text
}

/// Wraps a note into rows of at most `room` characters, between words; a command in backticks
/// is kept on one row where it fits.
fn note_rows(note: &str, room: usize) -> Vec<String> {
    let mut words: Vec<String> = Vec::new();
    let mut open = false;
    for word in note.split_whitespace() {
        match words.last_mut() {
            Some(last) if open => {
                last.push(' ');
                last.push_str(word);
            }
            _ => words.push(word.to_owned()),
        }
        if !word.matches('`').count().is_multiple_of(2) {
            open = !open;
        }
    }
    let mut rows: Vec<String> = Vec::new();
    for word in words {
        // A command longer than a row breaks between its words after all.
        let parts: Vec<&str> = if word.chars().count() > room {
            word.split(' ').collect()
        } else {
            vec![word.as_str()]
        };
        for part in parts {
            match rows.last_mut() {
                Some(row) if row.chars().count() + 1 + part.chars().count() <= room => {
                    row.push(' ');
                    row.push_str(part);
                }
                _ => rows.push(part.to_owned()),
            }
        }
    }
    rows
}

/// One value as the file writes it, a string without its quotes (`utter config get <key>`).
pub fn value_text(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        other => toml_value(other).to_string().trim().to_owned(),
    }
}

/// `settings` with `key` set from `text` as typed after `utter config set`: a TOML value
/// (`200`, `true`, `{ kind = "primary" }`), else the text as a string; `on`/`off` for a switch;
/// empty for the default. The error says why the value is invalid.
pub fn with_value(settings: &Settings, key: &str, text: &str) -> Result<Settings, String> {
    let Some(key) = setting_key(key) else {
        return Err(format!(
            "no setting \"{key}\"; `utter config get` lists them"
        ));
    };
    let key = key.as_str();
    let text = text.trim();
    if cfg!(windows) && allowed::needs_a_mac(key, text) {
        return Err(format!("{key}: {text} runs on macOS only"));
    }
    let mut form = to_file_form(settings);
    if text.is_empty() {
        let default = form_get(&to_file_form(&Settings::default()), key).cloned();
        form_set(&mut form, key, default);
        return Ok(read_form(form).settings);
    }
    let mut candidates = Vec::new();
    if let Ok(table) = toml::from_str::<toml::Table>(&format!("v = {text}"))
        && let Some(Ok(value)) = table.get("v").map(serde_json::to_value)
    {
        candidates.push(value);
    }
    match text.to_ascii_lowercase().as_str() {
        "on" | "yes" => candidates.push(Value::Bool(true)),
        "off" | "no" => candidates.push(Value::Bool(false)),
        _ => {}
    }
    candidates.push(Value::String(text.to_owned()));
    let mut why = String::new();
    for candidate in candidates {
        form_set(&mut form, key, Some(candidate));
        let reading = read_form(form.clone());
        match reading
            .problems
            .iter()
            .find(|p| p.key.as_deref() == Some(key))
        {
            // Report why the most literal reading (a number as a number) was refused: clearest.
            Some(problem) if why.is_empty() => why = problem.message.clone(),
            Some(_) => {}
            None => return Ok(reading.settings),
        }
    }
    match allowed::allowed(key) {
        Some(takes) => Err(format!("{key}: {why}; it takes {takes}")),
        None => Err(format!("{key}: {why}")),
    }
}

/// `settings` with `key` copied from `other` (used to revert a change that was not applied).
pub fn with_field_of(settings: &Settings, other: &Settings, key: &str) -> Settings {
    let mut form = to_file_form(settings);
    form_set(&mut form, key, form_get(&to_file_form(other), key).cloned());
    read_form(form).settings
}

/// `current` with each setting the edit changed (differing between `opened`, the file as the
/// editor opened it, and `edited`) taken from `edited`. A setting changed elsewhere while the
/// editor was open keeps its new value.
pub fn edited_onto(current: &Settings, opened: &Settings, edited: &Settings) -> Settings {
    changed_keys(opened, edited)
        .iter()
        .fold(current.clone(), |settings, key| {
            with_field_of(&settings, edited, key)
        })
}

/// The settings' keys whose values differ between `a` and `b`.
pub fn changed_keys(a: &Settings, b: &Settings) -> Vec<String> {
    let (a, b) = (to_file_form(a), to_file_form(b));
    setting_keys()
        .filter(|key| form_get(&a, key) != form_get(&b, key))
        .collect()
}

/// The file's size and modified time, to detect an edit made by hand.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct FileStamp {
    modified: SystemTime,
    len: u64,
}

fn stamp(path: &Path) -> Option<FileStamp> {
    let meta = std::fs::metadata(path).ok()?;
    Some(FileStamp {
        modified: meta.modified().ok()?,
        len: meta.len(),
    })
}

fn now_ms() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or_default()
}

/// Copies `path` to `settings-unreadable-<ms>.<extension>` beside it; false on failure.
fn keep_aside(path: &Path) -> bool {
    let extension = path.extension().and_then(|e| e.to_str()).unwrap_or("toml");
    let aside = path.with_file_name(format!("settings-unreadable-{}.{extension}", now_ms()));
    match std::fs::copy(path, &aside) {
        Ok(_) => {
            tracing::warn!(aside = %aside.display(), "settings file kept aside");
            true
        }
        Err(error) => {
            tracing::error!(%error, "settings file not copied aside; it will not be overwritten");
            false
        }
    }
}

/// Writes `text` to `path` through a flushed temporary sibling and a rename.
fn write_atomically(path: &Path, text: &str) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let temporary = path.with_extension("toml.tmp");
    {
        let mut file = std::fs::File::create(&temporary)?;
        std::io::Write::write_all(&mut file, text.as_bytes())?;
        file.sync_all()?;
    }
    std::fs::rename(&temporary, path)
}

/// The settings file as the running app holds it; the app is the only program that writes it.
#[derive(Debug)]
pub struct SettingsFile {
    path: PathBuf,
    /// Set when the file had an invalid value and could not be copied aside: it is then never
    /// overwritten, so the person's text is not lost.
    holds_writes: bool,
    /// The file's stamp as last read or written here; a different stamp means an edit by hand.
    seen: Option<FileStamp>,
}

impl SettingsFile {
    /// `settings.toml` in `dir`.
    pub fn path_in(dir: &Path) -> PathBuf {
        dir.join(FILE_NAME)
    }

    /// Reads `settings.toml` in `dir` for the app; the defaults when there is none. A file with
    /// an invalid value is first copied aside.
    pub fn open(dir: &Path) -> (Self, Reading) {
        let path = Self::path_in(dir);
        let mut file = Self {
            path: path.clone(),
            holds_writes: false,
            seen: None,
        };
        let reading = match std::fs::read_to_string(&path) {
            Ok(text) => {
                let reading = read_toml(&text);
                if reading.lossy {
                    file.holds_writes = !keep_aside(&path);
                }
                file.seen = stamp(&path);
                reading
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Reading::no_file(),
            Err(error) => {
                file.holds_writes = !keep_aside(&path);
                Reading::defaults(Problem::new(
                    None,
                    format!("{FILE_NAME} could not be read ({error})"),
                ))
            }
        };
        (file, reading)
    }

    /// The settings as `utter` reads them without the app: `settings.toml`, else the defaults.
    /// Nothing is written.
    pub fn peek(dir: &Path) -> Reading {
        match std::fs::read_to_string(Self::path_in(dir)) {
            Ok(text) => read_toml(&text),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Reading::no_file(),
            Err(error) => Reading::defaults(Problem::new(
                None,
                format!("{FILE_NAME} could not be read ({error})"),
            )),
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Writes `settings` into the file, changing only the values that differ.
    pub fn write(&mut self, settings: &Settings) -> std::io::Result<()> {
        let current = match std::fs::read_to_string(&self.path) {
            Ok(text) => text,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => String::new(),
            Err(error) => return Err(error),
        };
        self.write_text(&merged_text(&current, settings))
    }

    /// Writes the change from `previous` (the settings in use) to `next`. When the file was
    /// edited by hand since it was last read here, only the changed keys are written over that
    /// edit, so it is not undone; the next reread picks it up. A file with an invalid value is
    /// copied aside first.
    pub fn write_change(&mut self, previous: &Settings, next: &Settings) -> std::io::Result<()> {
        if stamp(&self.path) == self.seen {
            return self.write(next);
        }
        let current = match std::fs::read_to_string(&self.path) {
            Ok(text) => text,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return self.write(next);
            }
            Err(error) => return Err(error),
        };
        let reading = read_toml(&current);
        if reading.lossy && !self.holds_writes {
            self.holds_writes = !keep_aside(&self.path);
        }
        let target = changed_keys(previous, next)
            .iter()
            .fold(reading.keeping_unread(previous), |settings, key| {
                with_field_of(&settings, next, key)
            });
        self.write_text(&merged_text(&current, &target))
    }

    /// Writes `text` as the whole file (`utter config edit`'s text, as the person saved it).
    pub fn write_text(&mut self, text: &str) -> std::io::Result<()> {
        if self.holds_writes {
            return Err(std::io::Error::other(format!(
                "{FILE_NAME} did not read and could not be copied aside"
            )));
        }
        // A hand edit not yet read was merged into what is written; clearing the stamp makes
        // the next reread pick it up, so that edit is applied too.
        let edited = stamp(&self.path) != self.seen;
        write_atomically(&self.path, text)?;
        self.seen = if edited { None } else { stamp(&self.path) };
        Ok(())
    }

    /// The file read again if it changed since it was last read or written here; `None` when it
    /// did not, or is gone. A file with an invalid value is copied aside first.
    pub fn reread_if_changed(&mut self) -> Option<Reading> {
        let now = stamp(&self.path)?;
        if self.seen == Some(now) {
            return None;
        }
        self.seen = Some(now);
        let text = match std::fs::read_to_string(&self.path) {
            Ok(text) => text,
            Err(error) => {
                tracing::warn!(%error, "settings.toml changed but could not be read");
                return None;
            }
        };
        let reading = read_toml(&text);
        // A file read whole again lifts the hold an earlier one left.
        self.holds_writes = reading.lossy && !keep_aside(&self.path);
        Some(reading)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::{CleanupEngine, OverlayPlace, Shortcut, ShortcutKind};

    #[test]
    fn keys_are_the_fields_with_shortcuts_in_one_table() {
        assert!(field_names().contains(&"hold_shortcut"));
        assert!(file_keys().any(|k| k == "shortcuts"));
        assert!(!file_keys().any(|k| k == "hold_shortcut"));
        assert_eq!(setting_key("hold").as_deref(), Some("shortcuts.hold"));
        assert_eq!(
            setting_key("hold_shortcut").as_deref(),
            Some("shortcuts.hold")
        );
        assert_eq!(setting_key("holdd"), None);
    }

    #[test]
    fn a_new_file_lists_the_changed_values_and_reads_back() {
        let settings = Settings {
            model: Some("nemotron-3.5-1120ms".into()),
            overlay_place: Some(OverlayPlace { x: 100, y: 960 }),
            cleanup_fallback: Some(CleanupEngine::Cloud),
            hold_shortcut: Some(Shortcut {
                key_code: 61,
                modifiers: 0,
                kind: ShortcutKind::ModifierKey,
                exact_modifier_key_codes: None,
            }),
            ..Settings::default()
        };
        let text = merged_text("", &settings);
        assert!(text.starts_with("# Utter's settings."));
        assert!(
            !text.contains("language ="),
            "a default is left out of a new file"
        );
        assert!(text.contains("model = \"nemotron-3.5-1120ms\""));
        assert!(
            text.contains("overlay_place = { x = 100, y = 960 }"),
            "{text}"
        );
        assert!(text.contains("cleanup_fallback = \"cloud\""));
        assert!(text.contains("kind = \"modifier_key\""));
        assert!(
            !text.contains("microphone"),
            "an empty optional value is left out"
        );
        let reading = read_toml(&text);
        assert_eq!(reading.problems, Vec::new());
        assert_eq!(reading.settings, settings);
    }

    #[test]
    fn a_write_keeps_comments_order_and_unknown_keys() {
        let text =
            "# mine\nlanguage = \"en\" # spoken\nmy_note = 1\n\n# which model\nmodel = \"a\"\n";
        let mut settings = read_toml(text).settings;
        assert_eq!(settings.language, "en");
        settings.model = Some("nemotron-3.5-1120ms".into());
        let written = merged_text(text, &settings);
        assert_eq!(
            written,
            "# mine\nlanguage = \"en\" # spoken\nmy_note = 1\n\n# which model\nmodel = \"nemotron-3.5-1120ms\"\n"
        );
        settings.model = None;
        let written = merged_text(&written, &settings);
        assert!(!written.lines().any(|l| l.starts_with("model =")));
        assert!(written.contains("my_note = 1"));
    }

    #[test]
    fn a_bad_value_falls_back_alone_and_an_unknown_key_is_named() {
        let reading = read_toml("model = \"m\"\nlanguage = 7\ncleanup = true\nhold_shotcut = 1\n");
        assert_eq!(reading.settings.model.as_deref(), Some("m"));
        assert!(reading.settings.cleanup);
        assert_eq!(reading.settings.language, "auto");
        assert!(reading.lossy);
        let keys: Vec<_> = reading.problems.iter().map(|p| p.key.clone()).collect();
        assert_eq!(
            keys,
            vec![Some("hold_shotcut".into()), Some("language".into())]
        );
        let old = Settings {
            language: "en".into(),
            ..Settings::default()
        };
        assert_eq!(reading.keeping_unread(&old).language, "en");
        assert!(reading.keeping_unread(&old).cleanup);
        // The next write puts the fallen-back value in the file.
        let written = merged_text("language = 7\n", &reading.settings);
        assert_eq!(read_toml(&written).problems, Vec::new());
    }

    /// `shortcuts = "Right Option"` in place of the table keeps every shortcut the running app
    /// has, not the defaults.
    #[test]
    fn shortcuts_that_are_not_a_table_keep_every_role() {
        let old = with_value(&Settings::default(), "hold", "F5").expect("set");
        let old = with_value(&old, "toggle", "F6").expect("set");
        let reading = read_toml("language = \"en\"\nshortcuts = \"Right Option\"\n");
        assert!(reading.lossy);
        assert_eq!(
            reading.problems.first().and_then(|p| p.key.as_deref()),
            Some("shortcuts")
        );
        let kept = reading.keeping_unread(&old);
        assert_eq!(kept.hold_shortcut, old.hold_shortcut);
        assert_eq!(kept.toggle_shortcut, old.toggle_shortcut);
        assert_eq!(kept.language, "en");
        assert_ne!(old.hold_shortcut, Settings::default().hold_shortcut);
    }

    #[test]
    fn config_set_reads_the_text_as_the_setting_needs() {
        let settings = Settings::default();
        let set = |key: &str, text: &str| with_value(&settings, key, text);
        assert_eq!(set("language", "en").expect("set").language, "en");
        assert_eq!(
            set("start_delay_ms", "200").expect("set").start_delay_ms,
            200
        );
        // A number not offered is refused, not quietly made another.
        let why = set("recording_limit_minutes", "3").expect_err("refused");
        assert!(why.contains("3 is not offered"), "{why}");
        assert!(set("start_delay_ms", "130").is_err());
        assert!(set("cleanup", "on").expect("set").cleanup);
        assert!(
            !set("press_enter_command", "false")
                .expect("set")
                .press_enter_command
        );
        assert_eq!(
            set("model", "123").expect("set").model.as_deref(),
            Some("123")
        );
        assert_eq!(
            set("overlay_place", "{ x = 120, y = 40 }")
                .expect("set")
                .overlay_place,
            Some(OverlayPlace { x: 120, y: 40 })
        );
        let with_model = set("model", "m").expect("set");
        assert_eq!(
            with_value(&with_model, "model", "").expect("set").model,
            None
        );
        assert!(set("cleanup", "maybe").is_err());
        assert!(set("overlay_place", "middle").is_err());
        let meeting = set("meeting_model", "nemotron-3.5-1120ms").expect("set");
        assert_eq!(
            meeting.meeting_model.as_deref(),
            Some("nemotron-3.5-1120ms")
        );
        assert_eq!(
            set("meeting_summary", "cloud")
                .expect("set")
                .meeting_summary,
            crate::settings::MeetingSummarySource::Cloud
        );
        assert_eq!(
            set("meeting_summary", "gemma-4-e4b")
                .expect("set")
                .meeting_summary,
            crate::settings::MeetingSummarySource::Gemma
        );
        assert!(set("meeting_summary", "apple").is_err());
        assert!(
            set("hold_shotcut", "x")
                .expect_err("unknown")
                .contains("no setting")
        );
    }

    #[test]
    fn a_claude_plan_summary_is_set_and_others_refused() {
        let set = |key: &str, value: &str| with_value(&Settings::default(), key, value);
        assert_eq!(
            set("meeting_summary", "claude-plan")
                .expect("set")
                .meeting_summary,
            crate::settings::MeetingSummarySource::ClaudePlan
        );
        let form = to_file_form(&set("meeting_summary", "claude-plan").expect("set"));
        assert_eq!(
            form_get(&form, "meeting_summary")
                .map(value_text)
                .as_deref(),
            Some("claude-plan")
        );
        assert!(set("meeting_summary", "claude").is_err());
        assert!(set("meeting_summary", "claude_plan").is_err());
    }

    #[test]
    fn the_claude_plan_model_is_a_model_id_or_refused() {
        let set = |value: &str| with_value(&Settings::default(), "claude_plan_model", value);
        assert_eq!(Settings::default().claude_plan_model, "claude-sonnet-5-5");
        assert_eq!(
            set("claude-opus-5-5").expect("set").claude_plan_model,
            "claude-opus-5-5"
        );
        assert_eq!(set("opus").expect("set").claude_plan_model, "opus");
        for bad in [
            "--dangerously-skip-permissions",
            "claude sonnet",
            "claude;rm",
        ] {
            let why = set(bad).expect_err(bad);
            assert!(why.contains("is not a model id"), "{bad}: {why}");
        }
        // Empty is the default again, as for every setting.
        let opus = set("claude-opus-5-5").expect("set");
        assert_eq!(
            with_value(&opus, "claude_plan_model", "")
                .expect("set")
                .claude_plan_model,
            "claude-sonnet-5-5"
        );
    }

    #[test]
    fn the_full_listing_says_what_each_setting_takes_and_still_reads() {
        let text = described_text(&Settings::default(), None);
        let line = |start: &str| {
            text.lines()
                .find(|line| line.starts_with(start))
                .unwrap_or_else(|| panic!("no {start} in\n{text}"))
                .to_owned()
        };
        assert!(line("# cleanup_fallback is not set").contains("# local | cloud — empty for none"));
        assert!(line("start_delay_ms = 0").ends_with("# 0 to 500 ms — in steps of 25"));
        assert!(line("cleanup = ").ends_with("# on | off"));
        assert!(line("# microphone is not set").contains("# a microphone's id"));
        assert!(line("# hold is not set").contains("a key name"));
        let reading = read_toml(&text);
        assert_eq!(reading.problems, Vec::new());
        assert_eq!(reading.settings, Settings::default());
    }

    /// Within 80 columns a long note runs on in comments under itself, or under the column when
    /// its setting is long; within 50 each note is under its setting; and the listing still
    /// reads as the settings.
    #[test]
    fn the_listing_fits_a_terminal_and_still_reads() {
        let settings = Settings {
            microphone: Some("coreaudio:BuiltInMicrophoneDevice".into()),
            ..Settings::default()
        };
        let narrow = described_text(&settings, Some(50));
        for line in narrow.lines().filter(|line| line.contains('#')) {
            assert!(line.chars().count() <= 50, "{line}");
        }
        assert!(
            narrow.starts_with("start_delay_ms = 0\n  # 0 to 500 ms"),
            "{narrow}"
        );
        assert_eq!(read_toml(&narrow).settings, settings);
        let text = described_text(&settings, Some(80));
        for line in text.lines().filter(|line| line.contains('#')) {
            assert!(line.chars().count() <= 80, "{line}");
        }
        let at = |start: &str| {
            text.lines()
                .position(|line| line.starts_with(start))
                .unwrap_or_else(|| panic!("no {start} in\n{text}"))
        };
        let lines: Vec<&str> = text.lines().collect();
        let hold = at("# hold is not set");
        assert!(lines[hold].contains("# a key name"), "{text}");
        assert!(lines[hold + 1].trim_start().starts_with("# "), "{text}");
        let microphone = at("microphone = ");
        assert_eq!(
            lines[microphone], "microphone = \"coreaudio:BuiltInMicrophoneDevice\"",
            "too little room after it: the note goes under it"
        );
        assert!(
            lines[microphone + 1].contains("# a microphone's id"),
            "{text}"
        );
        assert!(
            text.contains("# (`utter models list`)") || text.contains("id (`utter models list`)"),
            "a command stays whole: {text}"
        );
        let reading = read_toml(&text);
        assert_eq!(reading.problems, Vec::new());
        assert_eq!(reading.settings, settings);
    }

    #[test]
    fn a_value_that_does_not_read_says_what_the_setting_takes() {
        let why = with_value(&Settings::default(), "cleanup_fallback", "big").expect_err("refused");
        assert!(
            why.ends_with("it takes local | cloud — empty for none"),
            "{why}"
        );
    }

    #[test]
    fn a_field_goes_back_alone() {
        let old = Settings::default();
        let next = Settings {
            model: Some("m".into()),
            language: "en".into(),
            ..Settings::default()
        };
        assert_eq!(
            changed_keys(&old, &next),
            vec!["model".to_owned(), "language".to_owned()]
        );
        let back = with_field_of(&next, &old, "model");
        assert_eq!(back.model, None);
        assert_eq!(back.language, "en");
    }

    /// `utter config edit` applies what the person changed in the copy, not every value the copy
    /// holds: the overlay moved while the editor was open stays where it was moved.
    #[test]
    fn an_edit_changes_only_what_was_edited() {
        let opened = "# mine\nlanguage = \"en\"\n";
        let edited = "# mine\nlanguage = \"hi\"\ncleanup = false\n";
        let current = Settings {
            language: "en".into(),
            overlay_place: Some(OverlayPlace { x: 900, y: 40 }),
            ..Settings::default()
        };
        let next = edited_onto(
            &current,
            &read_toml(opened).settings,
            &read_toml(edited).settings,
        );
        assert_eq!(next.language, "hi");
        assert!(!next.cleanup);
        assert_eq!(next.overlay_place, Some(OverlayPlace { x: 900, y: 40 }));
        let written = merged_text(edited, &next);
        assert!(written.contains("# mine"), "{written}");
        assert!(
            written.contains("overlay_place = { x = 900, y = 40 }"),
            "{written}"
        );
        assert_eq!(read_toml(&written).settings, next);
        // A setting both changed is the person's.
        let moved = "# mine\nlanguage = \"en\"\noverlay_place = { x = 100, y = 960 }\n";
        let next = edited_onto(
            &current,
            &read_toml(opened).settings,
            &read_toml(moved).settings,
        );
        assert_eq!(next.overlay_place, Some(OverlayPlace { x: 100, y: 960 }));
    }

    #[test]
    fn shortcuts_are_written_by_key_name_under_their_table() {
        let settings = with_value(&Settings::default(), "hold", "Right Option").expect("set");
        let settings =
            with_value(&settings, "shortcuts.toggle", "Ctrl + Right Option").expect("set");
        let settings = with_value(&settings, "toggle", "off").expect("set");
        let text = merged_text("# mine\nlanguage = \"en\"\n", &settings);
        let os_option = if cfg!(windows) { "Alt" } else { "Option" };
        assert!(text.contains("[shortcuts]"), "{text}");
        assert!(
            text.contains(&format!("hold = \"Right {os_option}\"")),
            "{text}"
        );
        assert!(text.contains("toggle = \"off\""), "{text}");
        let reading = read_toml(&text);
        assert_eq!(reading.problems, Vec::new());
        assert_eq!(reading.settings, settings);
        // A comment inside the table stays when another role changes.
        let commented = text.replace("[shortcuts]\n", "[shortcuts]\n# my hold key\n");
        let changed = with_value(&settings, "toggle", "F5").expect("set");
        let written = merged_text(&commented, &changed);
        assert!(written.contains("# my hold key"), "{written}");
        assert!(written.contains("toggle = \"F5\""), "{written}");
        assert!(
            with_value(&settings, "hold", "Right Opshun")
                .expect_err("refused")
                .contains("shortcuts.hold")
        );
    }

    #[test]
    fn shortcuts_in_key_codes_still_read() {
        // As older files have them, and as a binding with no exact name is kept.
        let old = read_toml(
            "hold_shortcut = { key_code = 61, modifiers = 0, kind = \"modifier_key\" }\n",
        );
        assert_eq!(old.problems, Vec::new());
        assert_eq!(
            old.settings.hold_shortcut.as_ref().map(|s| s.key_code),
            Some(61)
        );
        let table = read_toml(
            "[shortcuts]\nhold = { key_code = 61, modifiers = 0, kind = \"modifier_key\" }\n",
        );
        assert_eq!(table.settings, old.settings);
        // The next write moves the old top-level key under `[shortcuts]`, leaving none at the top.
        let top_level = "hold_shortcut = { key_code = 54, modifiers = 0, kind = \"modifier_key\" }\n\
                  [shortcuts]\ntoggle = \"off\"\n";
        let written = merged_text(top_level, &read_toml(top_level).settings);
        assert!(!written.contains("hold_shortcut"), "{written}");
        assert_eq!(read_toml(&written).settings, read_toml(top_level).settings);
        let bad = read_toml("[shortcuts]\nhold = \"Right Opshun\"\nwave = \"F5\"\n");
        assert!(bad.lossy);
        let keys: Vec<_> = bad.problems.iter().filter_map(|p| p.key.clone()).collect();
        assert_eq!(
            keys,
            vec!["shortcuts.hold".to_owned(), "shortcuts.wave".to_owned()]
        );
        // A role Utter does not have is named but kept, as an unknown setting is, so a write
        // sets nothing aside and leaves it in the file.
        let unknown = "[shortcuts]\nhold = \"F5\"\nwave = \"F6\"\n";
        let reading = read_toml(unknown);
        assert!(!reading.lossy, "{:?}", reading.problems);
        assert_eq!(reading.problems.len(), 1);
        let written = merged_text(
            unknown,
            &with_value(&reading.settings, "hold", "F7").expect("set"),
        );
        assert!(written.contains("wave = \"F6\""), "{written}");
    }

    #[test]
    fn config_get_lists_every_setting() {
        let text = described_text(&Settings::default(), None);
        assert!(text.contains("language = \"auto\""));
        assert!(text.contains("press_enter_command = true"));
        assert!(!text.lines().any(|l| l.starts_with("model =")));
        assert_eq!(value_text(&Value::String("en".into())), "en");
        assert_eq!(value_text(&Value::Bool(true)), "true");
    }

    #[test]
    fn text_that_is_not_toml_gives_the_defaults() {
        let reading = read_toml("model = \n");
        assert!(reading.lossy);
        assert_eq!(reading.settings, Settings::default());
        assert!(reading.problems[0].message.contains("does not read"));
        // What is used instead is the reader's to say: the defaults at launch, the settings in
        // use after a hand edit.
        let told = reading.problems[0].with_outcome("the settings in use are kept");
        assert!(told.ends_with("; the settings in use are kept"));
        assert!(!told.contains("defaults"));
        let field = read_toml("language = 42\n").problems[0].with_outcome("unused");
        assert!(field.starts_with("language: ") && !field.contains("unused"));
    }

    /// A hand edit outside what is offered runs as the default limit and nearest step, and
    /// `utter status` says so; the file is not taken as unreadable.
    #[test]
    fn a_number_not_offered_is_said() {
        let reading = read_toml("recording_limit_minutes = 3\nstart_delay_ms = 130\n");
        assert_eq!(reading.settings.recording_limit_minutes, 5);
        assert_eq!(reading.settings.start_delay_ms, 125);
        let keys: Vec<_> = reading
            .problems
            .iter()
            .filter_map(|p| p.key.as_deref())
            .collect();
        assert_eq!(keys, ["start_delay_ms", "recording_limit_minutes"]);
        assert!(!reading.lossy);
    }

    /// One temporary folder per test, removed at the end.
    struct Folder(PathBuf);

    impl Folder {
        fn new(name: &str) -> Self {
            let dir =
                std::env::temp_dir().join(format!("utter-common-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).expect("temp dir");
            Self(dir)
        }
    }

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn retired_settings_read_quietly_and_go_at_the_next_write() {
        // A comment above a retired key goes with it; one above a kept key stays.
        let text = "setup_done = true\nshow_in_dock = true\n# mine\nlanguage = \"en\"\n";
        let reading = read_toml(text);
        assert!(reading.problems.is_empty(), "{:?}", reading.problems);
        assert!(!reading.lossy);
        let written = merged_text(text, &reading.settings);
        assert!(written.contains("# mine\nlanguage"));
        assert!(!written.contains("setup_done") && !written.contains("show_in_dock"));
        assert!(written.contains("language = \"en\""));
    }

    /// A file with a setting of every removed feature.
    const DROPPED: &str = r#"# mine
language = "en"
capture_shortcut = { key_code = 8, modifiers = 0, kind = "key" }
paste_again_shortcut = { key_code = 9, modifiers = 0, kind = "key" }
see_changes_shortcut = { key_code = 7, modifiers = 0, kind = "key" }
capture_enabled = true
capture_destination = "apple_notes"
obsidian_vault = "/Users/me/Vault"
apple_notes_folder = "Journal/Daily"
apple_notes_title_format = "YYYY-MM-DD"
rewrite = true
rewrite_style = "manual"
rewrite_modifier = "command"
transforms_seeded = true
auto_transform = "B"
streaming_insertion = true
live_preview = true
center_words = "dimmed"
center_words_size = 40
center_words_lines = 3
overlay_always_visible = true
pill_opens = "window"

[shortcuts]
hold = "Right Option"
paste_again = "Cmd + Shift + V"
see_changes = "off"
capture = "F6"

[[transforms]]
id = "A"
name = "Polish"
instruction = "Fix grammar."

[[transforms]]
id = "B"
name = "Shorten"
instruction = "Make it shorter."
shortcut = "Ctrl+Alt+S"

[[transforms]]
id = "C"
name = "Bullet points"
instruction = "Turn it into a list."
"#;

    #[test]
    fn the_dropped_features_settings_read_quietly_and_go_at_the_next_write() {
        let reading = read_toml(DROPPED);
        assert!(reading.problems.is_empty(), "{:?}", reading.problems);
        assert!(!reading.lossy);
        assert_eq!(reading.settings.language, "en");
        assert!(reading.settings.hold_shortcut.is_some());
        let written = merged_text(DROPPED, &reading.settings);
        // The key is written by this OS's name for it.
        let hold = if cfg!(windows) {
            "Right Alt"
        } else {
            "Right Option"
        };
        assert_eq!(
            written,
            format!("# mine\nlanguage = \"en\"\n\n[shortcuts]\nhold = \"{hold}\"\n")
        );
    }

    #[test]
    fn the_terminal_screens_settings_read_quietly_and_go_at_the_next_write() {
        let text = "# mine\nlanguage = \"en\"\nterminal = \"ghostty\"\n\
                    meeting_terminal = \"iterm\"\nmeeting_opens_terminal = true\nuse_window = false\n";
        let reading = read_toml(text);
        assert!(reading.problems.is_empty(), "{:?}", reading.problems);
        assert!(!reading.lossy);
        let written = merged_text(text, &reading.settings);
        assert_eq!(written, "# mine\nlanguage = \"en\"\n");
    }

    #[test]
    fn the_overlay_screen_setting_reads_quietly_and_goes_at_the_next_write() {
        let text = "# mine\nlanguage = \"en\"\noverlay_display = { kind = \"display\", name = \"DELL\" }\n";
        let reading = read_toml(text);
        assert!(reading.problems.is_empty(), "{:?}", reading.problems);
        assert!(!reading.lossy);
        let written = merged_text(text, &reading.settings);
        assert_eq!(written, "# mine\nlanguage = \"en\"\n");
    }

    #[test]
    fn the_keep_recordings_setting_reads_quietly_and_goes_at_the_next_write() {
        let text = "# mine\nlanguage = \"en\"\nkeep_recordings = true\n";
        let reading = read_toml(text);
        assert!(reading.problems.is_empty(), "{:?}", reading.problems);
        assert!(!reading.lossy);
        let written = merged_text(text, &reading.settings);
        assert_eq!(written, "# mine\nlanguage = \"en\"\n");
    }

    #[test]
    fn a_renamed_setting_is_read_by_its_old_name_and_written_by_its_new_one() {
        // A model file stored under the old `cleanup_model_file` key stays chosen.
        let text = "cleanup_model_file = \"/m/mine.gguf\"\n";
        let file = read_toml(text);
        assert_eq!(file.settings.cleanup_model.as_deref(), Some("/m/mine.gguf"));
        let written = merged_text(text, &file.settings);
        assert!(
            written.contains("cleanup_model = \"/m/mine.gguf\""),
            "{written}"
        );
    }

    #[test]
    fn an_edit_by_hand_is_seen_and_a_write_of_our_own_is_not() {
        let dir = Folder::new("edit");
        let (mut file, _) = SettingsFile::open(&dir.0);
        let settings = Settings {
            language: "en".into(),
            ..Settings::default()
        };
        file.write(&settings).expect("write");
        assert!(file.reread_if_changed().is_none());
        let text = std::fs::read_to_string(file.path()).expect("read");
        std::fs::write(
            file.path(),
            text.replace("\"en\"", "\"auto\"") + "\ncleanup = true\n",
        )
        .expect("edit");
        let reading = file.reread_if_changed().expect("changed");
        assert_eq!(reading.settings.language, "auto");
        assert!(reading.settings.cleanup);
        assert!(file.reread_if_changed().is_none());
        // An edit not yet read when the app writes is merged and still read afterwards.
        std::fs::write(file.path(), "language = \"en\"\n").expect("edit");
        let settings = Settings {
            model: Some("m".into()),
            language: "en".into(),
            ..Settings::default()
        };
        file.write(&settings).expect("write");
        let reading = file.reread_if_changed().expect("still read");
        assert_eq!(reading.settings.language, "en");
        assert_eq!(reading.settings.model.as_deref(), Some("m"));
    }

    #[test]
    fn a_change_of_our_own_does_not_undo_an_edit_by_hand_not_yet_read() {
        let dir = Folder::new("keep-edit");
        let (mut file, _) = SettingsFile::open(&dir.0);
        let in_use = Settings {
            language: "en".into(),
            ..Settings::default()
        };
        file.write(&in_use).expect("write");
        // The person picks another language; before the app reads it, the overlay is dragged.
        let text = std::fs::read_to_string(file.path()).expect("read");
        std::fs::write(file.path(), text.replace("\"en\"", "\"hi\"")).expect("edit");
        let dragged = Settings {
            overlay_place: Some(OverlayPlace { x: 900, y: 40 }),
            ..in_use.clone()
        };
        file.write_change(&in_use, &dragged).expect("write");
        let reading = file.reread_if_changed().expect("the edit is still read");
        assert_eq!(reading.settings.language, "hi", "the edit by hand stays");
        assert_eq!(
            reading.settings.overlay_place,
            Some(OverlayPlace { x: 900, y: 40 })
        );
        // With nothing edited, a change is written as before.
        let moved = Settings {
            overlay_place: Some(OverlayPlace { x: 100, y: 960 }),
            ..reading.settings.clone()
        };
        file.write_change(&reading.settings, &moved).expect("write");
        assert!(file.reread_if_changed().is_none());
        let text = std::fs::read_to_string(file.path()).expect("read");
        assert!(
            text.contains("overlay_place = { x = 100, y = 960 }"),
            "{text}"
        );
        assert!(text.contains("language = \"hi\""));
    }

    #[test]
    fn a_file_with_a_bad_value_is_kept_aside() {
        let dir = Folder::new("aside");
        let text = "model = \"m\"\nlanguage = 7\n";
        std::fs::write(dir.0.join(FILE_NAME), text).expect("write");
        let (_, reading) = SettingsFile::open(&dir.0);
        assert!(reading.lossy);
        let aside: Vec<_> = std::fs::read_dir(&dir.0)
            .expect("dir")
            .filter_map(Result::ok)
            .filter(|e| {
                e.file_name()
                    .to_string_lossy()
                    .starts_with("settings-unreadable-")
            })
            .collect();
        assert_eq!(aside.len(), 1);
        assert_eq!(
            std::fs::read_to_string(aside[0].path()).expect("aside"),
            text
        );
    }

    #[test]
    fn clearing_the_last_shortcut_keeps_what_else_is_under_shortcuts() {
        let text = "[shortcuts]\n# mine\nhld = \"F5\"\n";
        let settings = Settings {
            hold_shortcut: None,
            toggle_shortcut: None,
            ..read_toml(text).settings
        };
        let written = merged_text(text, &settings);
        assert!(written.contains("# mine\nhld = \"F5\""), "{written}");
    }

    #[test]
    fn added_cleanup_models_are_tables_that_utter_config_does_not_take() {
        use utter_core::models::cleanup_catalog::{AddedModel, Drafter, Prompt, Runtime};
        let model = AddedModel {
            id: "mine".into(),
            name: "Mine".into(),
            detail: String::new(),
            file: "mine.gguf".into(),
            sha256: "1".repeat(64),
            size_bytes: 10,
            runtime: Runtime::Gemma,
            prompt: Prompt::UtterV4Rules,
            drafter: Some(Drafter {
                url: String::new(),
                file: "d.gguf".into(),
                sha256: "2".repeat(64),
                size_bytes: 5,
            }),
        };
        let settings = Settings {
            cleanup_models: vec![model.clone()],
            language: "en".into(),
            ..Settings::default()
        };
        let text = merged_text("# mine\nlanguage = \"auto\"\n", &settings);
        assert!(text.contains("[[cleanup_models]]"), "{text}");
        assert!(text.contains("runtime = \"gemma\""), "{text}");
        assert!(
            !text.contains("detail"),
            "an empty line is left out: {text}"
        );
        assert!(text.contains("# mine\nlanguage = \"en\""), "{text}");
        let reading = read_toml(&text);
        assert!(reading.problems.is_empty(), "{:?}", reading.problems);
        assert_eq!(reading.settings.cleanup_models, vec![model]);
        // Taking them all out leaves no table behind.
        let none = merged_text(&text, &Settings::default());
        assert!(!none.contains("cleanup_models"), "{none}");
        assert!(!config_keys().any(|k| k == CLEANUP_MODELS));
        assert!(with_value(&settings, CLEANUP_MODELS, "[]").is_err());
        assert!(!described_text(&settings, None).contains("cleanup_models"));
    }
}
