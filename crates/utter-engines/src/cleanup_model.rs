//! Downloaded cleanup models for the `llama-server` helper, listed by the catalog
//! (`models.json`) in the project's Hugging Face repo (see `utter_core::models::cleanup_catalog`).
//! The catalog is cached in the models folder so the list works offline. A copy already on this
//! computer is recognised by its SHA-256 and brought in instead of downloaded. Models the person
//! added in Settings (`cleanup_models` in settings.toml) join the list and are only ever brought
//! in from a copy.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, UNIX_EPOCH};

use utter_core::models::cleanup_catalog::{self, AddedModel, Catalog, Entry, Runtime};
use utter_core::models::helper_launch::{CLEANUP_CONTEXT_TOKENS, HelperModel};

use crate::models::{self, ModelError, ModelSpec};

/// The Hugging Face repo the catalog and models are published in.
pub const REPO: &str = "hpal007/utter-dictation-cleanup-GGUF";

/// The last fetched catalog, in the models folder.
const CATALOG_FILE: &str = "cleanup-models.json";

/// Cache of hashes of files outside the models folder, one tab-separated line each: SHA-256,
/// size, modified time (nanoseconds since 1970) and path.
const HASH_CACHE_FILE: &str = "checked-copies.txt";

const CATALOG_TIMEOUT: Duration = Duration::from_secs(20);

/// The catalog's URL on the `main` branch, so a newly published model shows up without an app
/// update.
pub fn catalog_url() -> String {
    format!("https://huggingface.co/{REPO}/resolve/main/models.json")
}

/// The cached catalog in `root` (empty before the first fetch) plus the person's `added` models.
pub fn cached(root: &Path, added: &[AddedModel]) -> Catalog {
    fs::read_to_string(root.join(CATALOG_FILE))
        .ok()
        .and_then(|text| cleanup_catalog::parse(&text).ok())
        .unwrap_or_default()
        .with_added(&checked(added))
}

/// `added` less the models that do not check out, each logged.
fn checked(added: &[AddedModel]) -> Vec<AddedModel> {
    added
        .iter()
        .filter(|model| match model.problem() {
            Some(problem) => {
                tracing::warn!(%problem, "an added cleanup model is not used");
                false
            }
            None => true,
        })
        .cloned()
        .collect()
}

/// When the catalog in `root` was last fetched; `None` before the first fetch.
pub fn fetched_at(root: &Path) -> Option<std::time::SystemTime> {
    fs::metadata(root.join(CATALOG_FILE)).ok()?.modified().ok()
}

/// Fetches the catalog, caches it in `root` and returns it with the person's `added` models;
/// blocking. A catalog that fails to parse is not cached, and the previous one stays.
pub fn refresh(root: &Path, added: &[AddedModel]) -> Result<Catalog, ModelError> {
    let network = |e: reqwest::Error| ModelError::Network(e.to_string());
    let client = reqwest::blocking::Client::builder()
        .timeout(CATALOG_TIMEOUT)
        .build()
        .map_err(network)?;
    let response = client.get(catalog_url()).send().map_err(network)?;
    if !response.status().is_success() {
        return Err(ModelError::Network(format!(
            "the cleanup models' list answered {}",
            response.status()
        )));
    }
    let text = response.text().map_err(network)?;
    let catalog = cleanup_catalog::parse(&text).map_err(ModelError::Unavailable)?;
    let disk = |e: std::io::Error| ModelError::Disk(e.to_string());
    fs::create_dir_all(root).map_err(disk)?;
    let writing = root.join(format!("{CATALOG_FILE}.writing"));
    fs::write(&writing, &text).map_err(disk)?;
    fs::rename(&writing, root.join(CATALOG_FILE)).map_err(disk)?;
    Ok(catalog.with_added(&checked(added)))
}

/// An entry's model and draft-model specs for the downloader. They are leaked once per distinct
/// entry and reused, since the catalog rarely changes and each refresh sees the same entries.
fn specs(entry: &Entry) -> (&'static ModelSpec, Option<&'static ModelSpec>) {
    static MADE: Mutex<Vec<(Entry, &'static ModelSpec, Option<&'static ModelSpec>)>> =
        Mutex::new(Vec::new());
    let mut made = MADE.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some((_, model, drafter)) = made.iter().find(|(seen, _, _)| seen == entry) {
        return (model, *drafter);
    }
    let text = |s: &str| -> &'static str { Box::leak(s.to_owned().into_boxed_str()) };
    let model: &'static ModelSpec = Box::leak(Box::new(ModelSpec {
        id: text(&entry.id),
        label: text(&entry.name),
        detail: text(&entry.detail),
        url: text(&entry.url(REPO)),
        sha256: text(&entry.sha256),
        size_bytes: entry.size_bytes,
        chunk_ms: 0,
    }));
    let drafter = entry.drafter.as_ref().map(|d| -> &'static ModelSpec {
        Box::leak(Box::new(ModelSpec {
            id: text(&format!("{}-drafter", entry.id)),
            label: text(&format!("{}'s drafter", entry.name)),
            detail: "",
            url: text(&d.url),
            sha256: text(&d.sha256),
            size_bytes: d.size_bytes,
            chunk_ms: 0,
        }))
    });
    made.push((entry.clone(), model, drafter));
    (model, drafter)
}

/// An entry's files with their names in the models folder: the model, then its drafter.
fn files(entry: &Entry) -> Vec<(&'static ModelSpec, &str)> {
    let (model, drafter) = specs(entry);
    let mut files = vec![(model, entry.file.as_str())];
    if let (Some(spec), Some(d)) = (drafter, &entry.drafter) {
        files.push((spec, d.file.as_str()));
    }
    files
}

/// A file's size and modified time (ns), the key its cached hash is valid for.
type FileStamp = (u64, u128);

/// The size and modified time of the file at `path`; `None` when there is no file.
fn file_stamp(path: &Path) -> Option<FileStamp> {
    let meta = fs::metadata(path).ok().filter(fs::Metadata::is_file)?;
    let modified = meta.modified().ok()?.duration_since(UNIX_EPOCH).ok()?;
    Some((meta.len(), modified.as_nanos()))
}

/// The cached hashes in `root`, by path.
fn read_hash_cache(root: &Path) -> HashMap<PathBuf, (FileStamp, String)> {
    let Ok(text) = fs::read_to_string(root.join(HASH_CACHE_FILE)) else {
        return HashMap::new();
    };
    text.lines()
        .filter_map(|line| {
            let mut parts = line.splitn(4, '\t');
            let hash = parts.next()?.to_owned();
            let size = parts.next()?.parse().ok()?;
            let modified = parts.next()?.parse().ok()?;
            Some((PathBuf::from(parts.next()?), ((size, modified), hash)))
        })
        .collect()
}

/// Writes the hash cache whole, under a temporary name first.
fn write_hash_cache(root: &Path, checked: &HashMap<PathBuf, (FileStamp, String)>) {
    let text: String = checked
        .iter()
        .map(|(path, ((size, modified), hash))| {
            format!("{hash}\t{size}\t{modified}\t{}\n", path.display())
        })
        .collect();
    let writing = root.join(format!("{HASH_CACHE_FILE}.writing"));
    let written = fs::create_dir_all(root).and_then(|()| fs::write(&writing, text));
    if written
        .and_then(|()| fs::rename(&writing, root.join(HASH_CACHE_FILE)))
        .is_err()
    {
        tracing::warn!(folder = %root.display(), "the hashes checked could not be remembered");
    }
}

/// The first of `places` holding `spec`'s file byte for byte: its size and SHA-256. Each file is
/// hashed once; the hash is cached in `root` by path, size and modified time.
pub(crate) fn copy_of(root: &Path, places: &[PathBuf], spec: &ModelSpec) -> Option<PathBuf> {
    let mut checked = read_hash_cache(root);
    let mut hashed = false;
    let mut found = None;
    for place in places {
        let Some(now @ (size, _)) = file_stamp(place) else {
            continue;
        };
        if size != spec.size_bytes {
            continue;
        }
        let hash = match checked.get(place) {
            Some((then, hash)) if *then == now => hash.clone(),
            _ => {
                let Ok(hash) = models::sha256_of(place) else {
                    continue;
                };
                tracing::info!(file = %place.display(), "hashed a copy of a model");
                checked.insert(place.clone(), (now, hash.clone()));
                hashed = true;
                hash
            }
        };
        if hash == spec.sha256 {
            found = Some(place.clone());
            break;
        }
    }
    if hashed {
        write_hash_cache(root, &checked);
    }
    found
}

/// The size and SHA-256 of the file at `path`, reporting `(bytes read, size)` as it hashes;
/// remembered in `root`'s hash cache, so bringing the file in later does not hash it again.
pub fn inspect(
    root: &Path,
    path: &Path,
    progress: &mut dyn FnMut(u64, u64),
) -> Result<(u64, String), ModelError> {
    use sha2::{Digest, Sha256};
    use std::io::Read;
    let disk = |error: std::io::Error| ModelError::Disk(error.to_string());
    let Some(now @ (size, _)) = file_stamp(path) else {
        return Err(ModelError::Disk(format!("no file at {}", path.display())));
    };
    let mut checked = read_hash_cache(root);
    if let Some((then, hash)) = checked.get(path)
        && *then == now
    {
        progress(size, size);
        return Ok((size, hash.clone()));
    }
    let mut file = fs::File::open(path).map_err(disk)?;
    let mut hasher = Sha256::new();
    let mut buffer = vec![0; 1 << 20];
    let mut done = 0;
    loop {
        let read = file.read(&mut buffer).map_err(disk)?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
        done += read as u64;
        progress(done, size);
    }
    let hash: String = hasher
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    if file_stamp(path) != Some(now) {
        return Err(ModelError::Disk(format!(
            "{} changed while it was read",
            path.display()
        )));
    }
    checked.insert(path.to_owned(), (now, hash.clone()));
    write_hash_cache(root, &checked);
    Ok((size, hash))
}

/// Brings the file at `path` (its size and SHA-256 as [`inspect`] found them) into `root` under
/// its own name, unless it is already there: a file in `root` stays where it is. Refuses a
/// different file already in `root` under that name. Answers the name.
pub fn bring_in_file(
    root: &Path,
    path: &Path,
    size_bytes: u64,
    sha256: &str,
) -> Result<String, ModelError> {
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .filter(|n| n.ends_with(".gguf"))
        .ok_or_else(|| ModelError::Disk(format!("{} is not a .gguf file", path.display())))?
        .to_owned();
    let target = root.join(&name);
    if path.parent() == Some(root) || target == path {
        return Ok(name);
    }
    let spec = ModelSpec {
        id: "added",
        label: "",
        detail: "",
        url: "",
        sha256: Box::leak(sha256.to_owned().into_boxed_str()),
        size_bytes,
        chunk_ms: 0,
    };
    if target.exists() {
        return match copy_of(root, std::slice::from_ref(&target), &spec) {
            Some(_) => Ok(name),
            None => Err(ModelError::Disk(format!(
                "another file named {name} is already in {}",
                root.display()
            ))),
        };
    }
    bring_in_as(root, path, &spec, &name)?;
    Ok(name)
}

/// Every GGUF file in `folders`, then `files`: candidates for a copy of a cleanup model, matched
/// by hash whatever their name.
pub fn places(folders: &[PathBuf], files: &[PathBuf]) -> Vec<PathBuf> {
    let mut places: Vec<PathBuf> = folders
        .iter()
        .filter_map(|folder| fs::read_dir(folder).ok())
        .flatten()
        .filter_map(|item| Some(item.ok()?.path()))
        .filter(|path| path.extension().is_some_and(|e| e == "gguf"))
        .collect();
    places.sort();
    places.extend(files.iter().cloned());
    places
}

/// The first of `places` that is `entry`'s model byte for byte, other than its own file in
/// `root`.
pub fn copy_among(root: &Path, places: &[PathBuf], entry: &Entry) -> Option<PathBuf> {
    let own = path(root, entry);
    let places: Vec<PathBuf> = places.iter().filter(|p| **p != own).cloned().collect();
    copy_of(root, &places, specs(entry).0)
}

/// Brings `copy`, a file [`copy_of`] found, into `root` as `name`. A copy in `root` itself (under
/// another name) is renamed; one elsewhere is copied under a temporary name (an APFS clone, which
/// takes no space), then moved into place once it is whole and `copy` has not changed since it
/// was hashed.
pub(crate) fn bring_in_as(
    root: &Path,
    copy: &Path,
    spec: &ModelSpec,
    name: &str,
) -> Result<(), ModelError> {
    let disk = |error: std::io::Error| ModelError::Disk(error.to_string());
    let Some(before) = copy_of(root, &[copy.to_owned()], spec).and_then(|found| file_stamp(&found))
    else {
        return Err(ModelError::Checksum);
    };
    fs::create_dir_all(root).map_err(disk)?;
    if copy.parent() == Some(root) {
        fs::rename(copy, root.join(name)).map_err(disk)?;
        tracing::info!(model = spec.id, from = %copy.display(), "model renamed in the models folder");
        return Ok(());
    }
    let incoming = root.join(format!("{name}.incoming"));
    fs::copy(copy, &incoming).map_err(disk)?;
    let whole = fs::metadata(&incoming).is_ok_and(|m| m.len() == spec.size_bytes);
    if !whole || file_stamp(copy) != Some(before) {
        let _ = fs::remove_file(&incoming);
        return Err(ModelError::Checksum);
    }
    fs::rename(&incoming, root.join(name)).map_err(disk)?;
    tracing::info!(model = spec.id, from = %copy.display(), "model brought in from a copy on this computer");
    Ok(())
}

/// Where `entry`'s model lives under `root`.
pub fn path(root: &Path, entry: &Entry) -> PathBuf {
    root.join(&entry.file)
}

/// Whether `entry`'s files are all in `root` at their sizes; the SHA-256 was checked when they
/// arrived.
pub fn is_downloaded(root: &Path, entry: &Entry) -> bool {
    files(entry)
        .iter()
        .all(|(spec, name)| fs::metadata(root.join(name)).is_ok_and(|m| m.len() == spec.size_bytes))
}

/// The helper launch settings for `entry`: a Qwen model drafts ahead from the prompt, since a
/// cleanup mostly repeats its transcript; a Gemma model uses its draft model; Gemma and LFM3
/// cache their whole sliding window, so each request does not re-read the system prompt; LFM3
/// turns off its GGUF's default repeat penalty, which drops words.
pub fn helper_model(root: &Path, entry: &Entry) -> HelperModel {
    let file = |name: &str| root.join(name).to_string_lossy().into_owned();
    HelperModel {
        id: entry.id.clone(),
        model_file: file(&entry.file),
        draft_file: entry.drafter.as_ref().map(|d| file(&d.file)),
        drafts_from_prompt: entry.runtime == Runtime::Qwen,
        context_tokens: CLEANUP_CONTEXT_TOKENS,
        swa_full: matches!(entry.runtime, Runtime::Gemma | Runtime::Lfm3),
        no_repeat_penalty: entry.runtime == Runtime::Lfm3,
    }
}

/// The helper launch settings for the person's own GGUF file, under a `file:` id, run as a Qwen
/// model.
pub fn own_helper_model(file: &str) -> HelperModel {
    HelperModel {
        id: format!("file:{file}"),
        model_file: file.to_owned(),
        draft_file: None,
        drafts_from_prompt: true,
        context_tokens: CLEANUP_CONTEXT_TOKENS,
        swa_full: false,
        no_repeat_penalty: false,
    }
}

/// Brings `entry`'s files into `root`, skipping any already there at its size: the model from
/// `copy` (a file [`copy_among`] found) or else downloaded; then its drafter from beside `copy`
/// under its own name, or else downloaded. Each is checked against its SHA-256. A local entry is
/// never downloaded: with no copy it is unavailable. Reports `(bytes so far, total)` across all
/// files; blocking.
pub fn download(
    root: &Path,
    entry: &Entry,
    copy: Option<&Path>,
    progress: &mut dyn FnMut(u64, u64),
    cancel: &AtomicBool,
) -> Result<(), ModelError> {
    let total = entry.size_with_drafter();
    let mut done = 0;
    for (index, (spec, name)) in files(entry).into_iter().enumerate() {
        let here = fs::metadata(root.join(name)).is_ok_and(|m| m.len() == spec.size_bytes);
        if !here {
            let source = match (index, copy) {
                (0, Some(copy)) => Some(copy.to_owned()),
                (_, Some(copy)) => copy_of(root, &[copy.with_file_name(name)], spec),
                (_, None) => None,
            };
            match source {
                Some(source) => bring_in_as(root, &source, spec, name)?,
                None if entry.local => {
                    return Err(ModelError::Unavailable(format!(
                        "{} was added on this computer, not published; put a copy of {name} in {}",
                        entry.name,
                        root.display()
                    )));
                }
                None => {
                    models::download_file(
                        root,
                        spec,
                        name,
                        &mut |bytes, _| progress(done + bytes, total),
                        cancel,
                    )?;
                }
            }
        }
        done += spec.size_bytes;
        progress(done, total);
    }
    Ok(())
}

/// Deletes `entry`'s files and any partial downloads, except a whole file another model in
/// `catalog` also uses (the Gemma models share their drafter); a partial one is no model's yet.
pub fn remove(root: &Path, catalog: &Catalog, entry: &Entry) -> Result<(), ModelError> {
    for (spec, name) in files(entry) {
        models::remove_partial(root, spec)?;
        if file_used(catalog, name, Some(&entry.id)) {
            continue;
        }
        match fs::remove_file(root.join(name)) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(ModelError::Disk(error.to_string())),
        }
    }
    Ok(())
}

/// Whether a model in `catalog`, other than the one with the id `except` names, has a file
/// named `name`.
pub fn file_used(catalog: &Catalog, name: &str, except: Option<&str>) -> bool {
    catalog
        .models
        .iter()
        .filter(|other| Some(other.id.as_str()) != except)
        .any(|other| files(other).iter().any(|(_, file)| *file == name))
}

/// Deletes the file `name` from `root` unless a model in `catalog` uses it; whether it went. A
/// file already gone counts as gone.
pub fn remove_unused(root: &Path, catalog: &Catalog, name: &str) -> Result<bool, ModelError> {
    if file_used(catalog, name, None) {
        return Ok(false);
    }
    match fs::remove_file(root.join(name)) {
        Ok(()) => Ok(true),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(true),
        Err(error) => Err(ModelError::Disk(error.to_string())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use utter_core::models::cleanup_catalog::{Drafter, Prompt};

    /// A hex SHA-256 of `bytes`.
    fn sha(bytes: &[u8]) -> String {
        use sha2::{Digest, Sha256};
        Sha256::digest(bytes)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect()
    }

    /// An entry of a few bytes, `bytes`, with a drafter of `drafter` when given.
    fn entry(id: &str, bytes: &[u8], drafter: Option<&[u8]>) -> Entry {
        Entry {
            id: id.into(),
            name: format!("Model {id}"),
            detail: String::new(),
            file: format!("{id}.gguf"),
            revision: "abc".into(),
            sha256: sha(bytes),
            size_bytes: bytes.len() as u64,
            runtime: if drafter.is_some() {
                Runtime::Gemma
            } else {
                Runtime::Qwen
            },
            prompt: Prompt::Utter,
            drafter: drafter.map(|d| Drafter {
                url: "https://example.com/d.gguf".into(),
                file: format!("{id}-d.gguf"),
                sha256: sha(d),
                size_bytes: d.len() as u64,
            }),
            recommended: false,
            replaces: Vec::new(),
            local: false,
        }
    }

    fn folder(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("utter-copies-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("dir");
        dir
    }

    /// `name` in the models folder `/m`, joined as this OS joins paths.
    fn in_m(name: &str) -> String {
        Path::new("/m").join(name).to_string_lossy().into_owned()
    }

    #[test]
    fn removing_a_model_keeps_the_drafter_another_model_shares() {
        let root = folder("remove-shared");
        let mut first = entry("g1", b"one", Some(b"drafter"));
        let mut second = entry("g2", b"two", Some(b"drafter"));
        for model in [&mut first, &mut second] {
            if let Some(drafter) = &mut model.drafter {
                drafter.file = "shared-d.gguf".into();
            }
        }
        for name in ["g1.gguf", "g2.gguf", "shared-d.gguf"] {
            fs::write(root.join(name), name).expect("file");
        }
        // A stopped download of the drafter left a partial: it is nobody's yet, so it goes.
        let drafter_partial = root.join(format!("{}.tar.bz2.incomplete", files(&first)[1].0.id));
        fs::write(&drafter_partial, "half").expect("partial");
        let catalog = Catalog {
            format: 1,
            models: vec![first.clone(), second.clone()],
        };
        remove(&root, &catalog, &first).expect("removed");
        assert!(!root.join("g1.gguf").exists());
        assert!(!drafter_partial.exists());
        assert!(root.join("shared-d.gguf").exists(), "g2 still needs it");
        assert!(root.join("g2.gguf").exists());
        let alone = Catalog {
            format: 1,
            models: vec![second.clone()],
        };
        remove(&root, &alone, &second).expect("removed");
        assert!(!root.join("shared-d.gguf").exists());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn a_file_no_model_uses_is_removed_and_a_used_one_stays() {
        let root = folder("remove-unused");
        let mut gemma = entry("g", b"one", Some(b"drafter"));
        if let Some(drafter) = &mut gemma.drafter {
            drafter.file = "kept-d.gguf".into();
        }
        for name in ["kept-d.gguf", "old-d.gguf"] {
            fs::write(root.join(name), name).expect("file");
        }
        let catalog = Catalog {
            format: 1,
            models: vec![gemma],
        };
        assert!(!remove_unused(&root, &catalog, "kept-d.gguf").expect("checked"));
        assert!(root.join("kept-d.gguf").exists(), "g still needs it");
        assert!(remove_unused(&root, &catalog, "old-d.gguf").expect("removed"));
        assert!(!root.join("old-d.gguf").exists());
        assert!(remove_unused(&root, &catalog, "old-d.gguf").expect("already gone"));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn the_helper_runs_each_kind_as_it_was_made_to_run() {
        let root = Path::new("/m");
        let qwen = helper_model(root, &entry("q", b"qwen", None));
        assert_eq!(qwen.id, "q");
        assert_eq!(qwen.model_file, in_m("q.gguf"));
        assert_eq!(qwen.context_tokens, 4_096);
        assert_eq!(qwen.draft_file, None);
        assert!(qwen.drafts_from_prompt);
        assert!(!qwen.swa_full);
        let gemma = helper_model(root, &entry("g", b"gemma", Some(b"drafter")));
        assert_eq!(gemma.draft_file.as_deref(), Some(in_m("g-d.gguf").as_str()));
        assert!(!gemma.drafts_from_prompt);
        assert!(gemma.swa_full);
        assert!(!gemma.no_repeat_penalty);
        let mut lfm3 = entry("l", b"lfm3", None);
        lfm3.runtime = Runtime::Lfm3;
        let lfm3 = helper_model(root, &lfm3);
        assert_eq!(lfm3.draft_file, None);
        assert!(!lfm3.drafts_from_prompt);
        assert!(lfm3.swa_full);
        assert!(lfm3.no_repeat_penalty);
        let own = own_helper_model("/models/mine.gguf");
        assert_eq!(own.id, "file:/models/mine.gguf");
        assert_eq!(own.model_file, "/models/mine.gguf");
    }

    #[test]
    fn a_copy_elsewhere_is_found_by_its_hash_and_hashed_once() {
        let dir = folder("found");
        let models = dir.join("models");
        let wanted = entry("m", b"the cleanup model", None);
        let other = dir.join("other.gguf");
        let same = dir.join("same.gguf");
        fs::write(&other, b"another model 123").expect("write");
        fs::write(&same, b"the cleanup model").expect("write");
        fs::write(dir.join("short.gguf"), b"short").expect("write");
        fs::write(dir.join("notes.txt"), b"the cleanup model").expect("write");
        let found = places(&[dir.clone(), dir.join("gone")], &[]);
        assert_eq!(found.len(), 3, "{found:?}");
        assert_eq!(copy_among(&models, &found, &wanted), Some(same.clone()));
        // Both files at the size were hashed and remembered; the short one was not read.
        let checked = read_hash_cache(&models);
        assert_eq!(checked.len(), 2, "{checked:?}");
        assert_eq!(checked[&same].1, wanted.sha256);
        // Remembered, and so believed, while the file's size and modified time are the same.
        let mut wrong = read_hash_cache(&models);
        let stamp_now = wrong[&same].0;
        wrong.insert(same.clone(), (stamp_now, "0".repeat(64)));
        write_hash_cache(&models, &wrong);
        assert_eq!(copy_among(&models, &found, &wanted), None);
        fs::remove_dir_all(&dir).expect("cleaned");
    }

    #[test]
    fn a_copy_under_an_older_name_in_the_models_folder_is_renamed() {
        let dir = folder("renamed");
        let wanted = entry("m", b"the cleanup model", None);
        let older = dir.join("older-name.gguf");
        fs::write(&older, b"the cleanup model").expect("write");
        let copy =
            copy_among(&dir, &places(std::slice::from_ref(&dir), &[]), &wanted).expect("found");
        download(
            &dir,
            &wanted,
            Some(&copy),
            &mut |_, _| {},
            &AtomicBool::new(false),
        )
        .expect("brought in");
        assert!(is_downloaded(&dir, &wanted));
        assert!(!older.exists());
        fs::remove_dir_all(&dir).expect("cleaned");
    }

    #[test]
    fn a_copy_and_the_drafter_beside_it_are_brought_in_with_no_download() {
        let dir = folder("brought");
        let models = dir.join("models");
        let wanted = entry("g", b"the cleanup model", Some(b"its drafter"));
        let copy = dir.join("mine.gguf");
        fs::write(&copy, b"the cleanup model").expect("write");
        fs::write(dir.join("g-d.gguf"), b"its drafter").expect("write");
        let mut reported = Vec::new();
        download(
            &models,
            &wanted,
            Some(&copy),
            &mut |done, total| reported.push((done, total)),
            &AtomicBool::new(false),
        )
        .expect("brought in");
        assert!(is_downloaded(&models, &wanted));
        assert!(copy.is_file(), "a copy elsewhere stays where it was");
        assert_eq!(reported, [(17, 28), (28, 28)]);
        // A file that is not the model is refused, and nothing lands.
        let other = entry("o", b"another one", None);
        let refused = download(
            &models,
            &other,
            Some(&copy),
            &mut |_, _| {},
            &AtomicBool::new(false),
        );
        assert!(matches!(refused, Err(ModelError::Checksum)), "{refused:?}");
        assert!(!models.join("o.gguf").exists());
        remove(&models, &Catalog::default(), &wanted).expect("removed");
        assert!(!is_downloaded(&models, &wanted));
        fs::remove_dir_all(&dir).expect("cleaned");
    }

    #[test]
    fn the_catalog_kept_reads_back_and_a_missing_one_is_empty() {
        let dir = folder("catalog");
        assert_eq!(cached(&dir, &[]), Catalog::default());
        let catalog = Catalog {
            format: cleanup_catalog::FORMAT,
            models: vec![entry("m", b"model", None)],
        };
        fs::write(
            dir.join(CATALOG_FILE),
            serde_json::to_string(&catalog).expect("json"),
        )
        .expect("write");
        assert_eq!(cached(&dir, &[]), catalog);
        assert!(catalog_url().ends_with("/resolve/main/models.json"));
        fs::remove_dir_all(&dir).expect("cleaned");
    }

    /// An added model with `bytes` as its file, on the v4 prompt.
    fn added(id: &str, bytes: &[u8]) -> AddedModel {
        AddedModel {
            id: id.into(),
            name: id.into(),
            detail: String::new(),
            file: format!("{id}.gguf"),
            sha256: sha(bytes),
            size_bytes: bytes.len() as u64,
            runtime: Runtime::Qwen,
            prompt: Prompt::UtterV4,
            drafter: None,
        }
    }

    #[test]
    fn added_models_follow_the_catalog_and_are_never_downloaded() {
        let dir = folder("added");
        let published = Catalog {
            format: cleanup_catalog::FORMAT,
            models: vec![entry("m", b"model", None)],
        };
        fs::write(
            dir.join(CATALOG_FILE),
            serde_json::to_string(&published).expect("json"),
        )
        .expect("write");
        let catalog = cached(&dir, &[added("v", b"mine")]);
        let ids: Vec<_> = catalog.models.iter().map(|e| e.id.as_str()).collect();
        assert_eq!(ids, ["m", "v"]);
        let mine = catalog.find("v").expect("listed");
        assert!(mine.local);
        assert_eq!(mine.prompt, Prompt::UtterV4);
        // With no copy there is nothing to fetch, and nothing is asked of the network.
        let refused = download(&dir, mine, None, &mut |_, _| {}, &AtomicBool::new(false));
        assert!(
            matches!(refused, Err(ModelError::Unavailable(_))),
            "{refused:?}"
        );
        // A copy is brought in as a published model's is.
        let copy = dir.join("elsewhere.gguf");
        fs::write(&copy, b"mine").expect("write");
        download(
            &dir,
            mine,
            Some(&copy),
            &mut |_, _| {},
            &AtomicBool::new(false),
        )
        .expect("brought in");
        assert!(is_downloaded(&dir, mine));
        // One that does not check out is left out.
        let mut broken = added("b", b"broken");
        broken.file = "../b.gguf".into();
        assert_eq!(cached(&dir, &[broken]), published);
        fs::remove_dir_all(&dir).expect("cleaned");
    }

    #[test]
    fn a_picked_file_is_hashed_once_and_brought_in_under_its_name() {
        let dir = folder("picked");
        let outside = folder("picked-outside");
        let picked = outside.join("my-model.gguf");
        fs::write(&picked, b"a model of mine").expect("write");
        let mut seen = Vec::new();
        let (size, hash) =
            inspect(&dir, &picked, &mut |done, total| seen.push((done, total))).expect("hashed");
        assert_eq!(
            (size, hash.as_str()),
            (15, sha(b"a model of mine").as_str())
        );
        assert_eq!(seen.last(), Some(&(15, 15)));
        let name = bring_in_file(&dir, &picked, size, &hash).expect("brought in");
        assert_eq!(name, "my-model.gguf");
        assert_eq!(fs::read(dir.join(&name)).expect("read"), b"a model of mine");
        // Picking it again finds it there; a different file of that name is refused.
        assert_eq!(
            bring_in_file(&dir, &picked, size, &hash).expect("there"),
            name
        );
        let other = folder("picked-other").join("my-model.gguf");
        fs::write(&other, b"another model!!").expect("write");
        let (size, hash) = inspect(&dir, &other, &mut |_, _| {}).expect("hashed");
        assert!(bring_in_file(&dir, &other, size, &hash).is_err());
        // A file already in the models folder stays where it is.
        let inside = dir.join("inside.gguf");
        fs::write(&inside, b"in the folder").expect("write");
        assert_eq!(
            bring_in_file(&dir, &inside, 13, &sha(b"in the folder")).expect("kept"),
            "inside.gguf"
        );
        assert!(bring_in_file(&dir, &outside.join("notes.txt"), 1, &sha(b"x")).is_err());
        for folder in [dir, outside, other.parent().expect("folder").to_owned()] {
            fs::remove_dir_all(folder).expect("cleaned");
        }
    }
}
