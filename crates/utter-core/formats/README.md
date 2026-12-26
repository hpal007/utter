# Formats

JSON Schemas for the files Utter writes for other programs to read. A
change to a format bumps the version at the end of its `$id` and changes its
schema and the code together; the tests fail when they disagree.

| Schema | Describes | Checked by |
|---|---|---|
| `dataset-record.schema.json` | One line of a training-data export's `manifest.jsonl`, and the column order of `manifest.csv` | `tests/export.rs`, and the History test in `src-tauri/src/history.rs` |
| `dictionary-export.schema.json` | The dictionary's export file, which `utter words export` writes and `utter words import` reads: entries and snippets; version 2 carries each entry's heard forms | `tests/dictionary_export.rs` |
