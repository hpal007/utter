//! The speech model catalog, and the downloader every model uses: resumable, checked against a
//! pinned size and SHA-256, unpacked beside the models folder and moved into place.
//! See reference/guides/speech.md, "Models".

use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use sha2::{Digest, Sha256};

use crate::asr::Shared;

/// A downloadable model package.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub struct ModelSpec {
    /// The id settings.toml stores (`nemotron-3.5-1120ms`).
    pub id: &'static str,
    pub label: &'static str,
    /// The line shown under the label.
    pub detail: &'static str,
    pub url: &'static str,
    pub sha256: &'static str,
    pub size_bytes: u64,
    /// The streaming chunk the model was exported with; also the silence fed to end a read.
    pub chunk_ms: u32,
}

/// The packages offered, in the order Settings lists them.
pub const CATALOG: &[ModelSpec] = &[
    ModelSpec {
        id: "tinyasr-utter",
        label: "TinyASR-Utter",
        detail: "Utter's own, for Hindi and English together. Words appear once you stop \
                 speaking, or in English only as you speak. Recommended. 71 MB.",
        // TinyASR's package with its Hindi pack trained further (GPL-3.0, so built outside
        // this repo), published with its source in `source/` beside it. The helper program in it is
        // built for each OS; the packs are the same.
        url: if cfg!(windows) {
            "https://huggingface.co/hpal007/tinyasr-utter/resolve/main/\
             tinyasr-utter-2026-12-30b-windows.tar.bz2"
        } else {
            "https://huggingface.co/hpal007/tinyasr-utter/resolve/main/\
             tinyasr-utter-2026-12-30b-macos.tar.bz2"
        },
        sha256: if cfg!(windows) {
            "16ea233a3e0910b129ea9e2f96727eb709591aaa4a134e0df79adae296795bb4"
        } else {
            "75c588ef1e28d6ac938fc7ed9d1003a02827215c76099f55dbc3f6e9a539780a"
        },
        size_bytes: if cfg!(windows) {
            71_076_353
        } else {
            71_007_827
        },
        chunk_ms: 0,
    },
    ModelSpec {
        id: "nemotron-3.5-1120ms",
        label: "Nemotron 3.5",
        detail: "Hindi, English and 38 other languages, detected as you speak. 475 MB.",
        url: "https://github.com/k2-fsa/sherpa-onnx/releases/download/asr-models/\
              sherpa-onnx-nemotron-3.5-asr-streaming-0.6b-1120ms-int8-2026-06-11.tar.bz2",
        sha256: "adbdd5e9fef87300c37cebfcfc4f1ebe56845c860c8a760af0a1dd65ce9beed3",
        size_bytes: 475_276_334,
        chunk_ms: 1120,
    },
    ModelSpec {
        id: "nemotron-en-1120ms",
        label: "Nemotron English",
        detail: "English only, whatever the language setting says. 464 MB.",
        url: "https://github.com/k2-fsa/sherpa-onnx/releases/download/asr-models/\
              sherpa-onnx-nemotron-speech-streaming-en-0.6b-1120ms-int8-2026-04-25.tar.bz2",
        sha256: "840c48deed02d4a5975716e7b12dc0a8b1ba620776c6366f7e5677d8907edd73",
        size_bytes: 463_945_058,
        chunk_ms: 1120,
    },
    ModelSpec {
        id: "cohere-nano",
        label: "Cohere Transcribe Nano",
        detail: "English only. Words appear once you stop speaking, and it can't learn your \
                 words. Being tried out. 348 MB.",
        // Exported from CohereLabs/cohere-transcribe-2.0-nano by tools/cohere_transcribe.py.
        url: "https://huggingface.co/hpal007/cohere-transcribe-2.0-nano-onnx-int8/resolve/main/\
              cohere-transcribe-2.0-nano-int8-2026-12-09.tar.bz2",
        sha256: "4dc0a585d7daa7fb76f7620fe054a217ab398b38543083b7f4e6c7d985b46acc",
        size_bytes: 348_005_790,
        // Read whole, not in chunks ([`ModelSpec::reads_whole`]).
        chunk_ms: 0,
    },
];

#[derive(Debug, thiserror::Error)]
pub enum ModelError {
    #[error("the download failed: {0}")]
    Network(String),
    /// There is no file to fetch: the host answered 401, 403, 404 or 410 (as Hugging Face does
    /// for a repository not published yet), or the model is not published.
    #[error("the file is not there to download: {0}")]
    Unavailable(String),
    #[error("the downloaded file is not the expected one (the source changed)")]
    Checksum,
    #[error("the model files could not be written: {0}")]
    Disk(String),
    #[error("the download was cancelled")]
    Cancelled,
    #[error("no model \"{0}\"")]
    Unknown(String),
}

/// The file in a model folder holding the SHA-256 of the package it was unpacked from. Its old
/// name is kept because renaming it would make every model download again.
pub(crate) const PACKAGE_HASH_FILE: &str = "utter-x-package.sha256";
/// Bytes read from the network per call.
const CHUNK: usize = 256 * 1024;
/// The shortest gap between two progress reports.
const PROGRESS_EVERY: Duration = Duration::from_millis(100);
/// How long connecting, waiting for headers, or one read may stall.
const STALL_TIMEOUT: Duration = Duration::from_secs(30);

/// Earlier packages that still work, by model id and SHA-256: one stays installed, and the catalog's
/// is offered as its update. TinyASR-Utter's of 26 Dec 2026 gives no words while someone speaks; its
/// first of 30 Dec writes Hindi and "I mean." on sound without speech.
const EARLIER: &[(&str, &str)] = &[
    (
        "tinyasr-utter",
        if cfg!(windows) {
            "a8ac37fd2dbdcb1e6f02a0700b1f8a70a157ae219debc24cefe5587857387cd6"
        } else {
            "9b4cda9626b3c1856897bdddeba1e6b0588dae4268e78a81693b2734bace0989"
        },
    ),
    (
        "tinyasr-utter",
        if cfg!(windows) {
            "3d523914086fa772ed8e96624f3e4c0c1be2accb2d8b026690d0aff0dc2b1d93"
        } else {
            "595586ef47c58c42a54ebeaa7bb5eb56599aefd1dd17e87d44d1d7820f71c9a3"
        },
    ),
];

impl ModelSpec {
    /// Whether the model knows English only: Nemotron's English export has no language prompt,
    /// so sherpa-onnx ignores the `language` option on its streams.
    pub fn is_english_only(&self) -> bool {
        self.id.starts_with("nemotron-en-") || self.id.starts_with("cohere-")
    }

    /// Whether the model reads a whole piece of audio at once (Cohere Transcribe, TinyASR-Utter)
    /// rather than streaming it: a dictation is read when the key comes up and a meeting's live
    /// line when its speaker pauses.
    pub fn reads_whole(&self) -> bool {
        self.id.starts_with("cohere-") || self.is_tiny()
    }

    /// Whether the model is TinyASR-Utter, run by the helper program in its package.
    pub fn is_tiny(&self) -> bool {
        self.id == "tinyasr-utter"
    }

    /// Whether `dir` holds every file the model needs.
    fn has_files(&self, dir: &Path) -> bool {
        if self.is_tiny() {
            return crate::asr::TINY_FILES
                .iter()
                .all(|name| dir.join(name).is_file());
        }
        has_model_files(dir, !self.reads_whole())
    }

    /// The language a dictation with this model is read in: English for an English-only model,
    /// else `chosen`, the language setting.
    pub fn language<'a>(&self, chosen: &'a str) -> &'a str {
        if self.is_english_only() { "en" } else { chosen }
    }

    /// The English-only model with the same chunk size, which replaces this multilingual one when
    /// the language is "en"; `None` for another language, an English-only model, or one that
    /// reads whole.
    pub fn english_counterpart(&self, language: &str) -> Option<&'static ModelSpec> {
        if language != "en" || self.is_english_only() || self.reads_whole() {
            return None;
        }
        CATALOG
            .iter()
            .find(|s| s.is_english_only() && s.chunk_ms == self.chunk_ms)
    }
}

/// The spec for `id`.
pub fn spec(id: &str) -> Option<&'static ModelSpec> {
    CATALOG.iter().find(|s| s.id == id)
}

/// The model a dictation runs: `chosen`, or, when the language is English, its English-only
/// counterpart once that is downloaded under `root`, since it is more accurate on English.
pub fn for_dictation(
    root: &Path,
    chosen: &'static ModelSpec,
    language: &str,
) -> &'static ModelSpec {
    chosen
        .english_counterpart(language)
        .filter(|english| is_installed(root, english))
        .unwrap_or(chosen)
}

/// The folder `spec` unpacks into, under `root`.
pub fn model_dir(root: &Path, spec: &ModelSpec) -> std::path::PathBuf {
    root.join(spec.id)
}

/// The partial download of the archive.
fn partial_path(root: &Path, spec: &ModelSpec) -> PathBuf {
    root.join(format!("{}.tar.bz2.incomplete", spec.id))
}

/// The ETag (or Last-Modified) the partial download was fetched against.
fn validator_path(root: &Path, spec: &ModelSpec) -> PathBuf {
    root.join(format!("{}.tar.bz2.incomplete.etag", spec.id))
}

/// The folder the archive unpacks into before it moves into place.
fn unpack_path(root: &Path, spec: &ModelSpec) -> PathBuf {
    root.join(format!("{}.unpacking", spec.id))
}

/// Whether every file the model needs is present and the package's hash matched when it was
/// unpacked, be it the catalog's package or an earlier one that still works.
pub fn is_installed(root: &Path, spec: &ModelSpec) -> bool {
    is_newest(root, spec) || has_package(root, spec, |hash| EARLIER.contains(&(spec.id, hash)))
}

/// Whether an earlier package of the model is installed, which [`download`] replaces.
pub fn has_update(root: &Path, spec: &ModelSpec) -> bool {
    is_installed(root, spec) && !is_newest(root, spec)
}

/// Whether the catalog's own package of the model is installed.
fn is_newest(root: &Path, spec: &ModelSpec) -> bool {
    has_package(root, spec, |hash| hash == spec.sha256)
}

/// Whether the model's files are there, from a package whose SHA-256 is one of those `wanted`.
fn has_package(root: &Path, spec: &ModelSpec, wanted: impl Fn(&str) -> bool) -> bool {
    let dir = model_dir(root, spec);
    fs::read_to_string(dir.join(PACKAGE_HASH_FILE)).is_ok_and(|text| wanted(text.trim()))
        && spec.has_files(&dir)
}

/// Whether `dir` holds `encoder*.onnx`, `decoder*.onnx`, `tokens.txt` and, for a transducer
/// (`joiner`), `joiner*.onnx`.
fn has_model_files(dir: &Path, joiner: bool) -> bool {
    let Ok(entries) = fs::read_dir(dir) else {
        return false;
    };
    let names: Vec<String> = entries
        .filter_map(Result::ok)
        .filter(|e| e.file_type().is_ok_and(|t| t.is_file()))
        .filter_map(|e| e.file_name().into_string().ok())
        .collect();
    let has = |prefix: &str| {
        names
            .iter()
            .any(|n| n.starts_with(prefix) && n.ends_with(".onnx"))
    };
    has("encoder")
        && has("decoder")
        && (!joiner || has("joiner"))
        && names.iter().any(|n| n == "tokens.txt")
}

/// Downloads `spec` into `root` (resuming a partial download), checks its SHA-256, unpacks it
/// and moves it into place, over an earlier package that stays until then: `loaded` has let go of
/// its files while they are swapped. Reports `(bytes so far, total)`. Blocking, and not on an async
/// runtime's thread (reqwest's blocking client); returns `Err(Cancelled)` soon after `cancel`
/// is set.
pub fn download(
    root: &Path,
    spec: &ModelSpec,
    loaded: &Shared,
    progress: &mut dyn FnMut(u64, u64),
    cancel: &AtomicBool,
) -> Result<(), ModelError> {
    if is_newest(root, spec) {
        progress(spec.size_bytes, spec.size_bytes);
        return Ok(());
    }
    fs::create_dir_all(root).map_err(disk)?;
    let archive = fetch(root, spec, progress, cancel)?;
    install(root, spec, loaded, &archive, cancel)?;
    let _ = fs::remove_file(&archive);
    let _ = fs::remove_file(validator_path(root, spec));
    tracing::info!(model = spec.id, "model installed");
    Ok(())
}

/// Downloads `spec`, a single file rather than a package, into `root` as `file_name` (resuming a
/// partial download) and returns its path once its SHA-256 matches. Reports `(bytes so far,
/// total)`; blocking, like `download`.
pub fn download_file(
    root: &Path,
    spec: &ModelSpec,
    file_name: &str,
    progress: &mut dyn FnMut(u64, u64),
    cancel: &AtomicBool,
) -> Result<PathBuf, ModelError> {
    fs::create_dir_all(root).map_err(disk)?;
    let partial = fetch(root, spec, progress, cancel)?;
    let target = root.join(file_name);
    fs::rename(&partial, &target).map_err(disk)?;
    let _ = fs::remove_file(validator_path(root, spec));
    tracing::info!(model = spec.id, "model file installed");
    Ok(target)
}

/// A model of several files in a folder of its own, each pinned by size and SHA-256.
pub(crate) struct FileSet<'a> {
    /// The model as a whole: `id` names its folder, `sha256` is the commit its files are pinned
    /// at, `size_bytes` their sizes together.
    pub model: &'a ModelSpec,
    /// Its files; `id` is the file's name.
    pub files: &'a [ModelSpec],
    /// The file in the folder naming the commit the others were checked against.
    pub marker: &'a str,
}

impl FileSet<'_> {
    /// Whether every file is in the model's folder under `root`, checked whole when it was
    /// downloaded.
    pub fn is_installed(&self, root: &Path) -> bool {
        let dir = model_dir(root, self.model);
        let marked = fs::read_to_string(dir.join(self.marker))
            .is_ok_and(|text| text.trim() == self.model.sha256);
        marked
            && self.files.iter().all(|spec| {
                fs::metadata(dir.join(spec.id)).is_ok_and(|m| m.len() == spec.size_bytes)
            })
    }

    /// Downloads each file into the model's folder under `root`, checking its SHA-256, and marks
    /// the folder once all are in. A file already there and whole is kept. Reports `(bytes so
    /// far, total)` over all of them; blocking, like [`download`].
    pub fn download(
        &self,
        root: &Path,
        progress: &mut dyn FnMut(u64, u64),
        cancel: &AtomicBool,
    ) -> Result<(), ModelError> {
        let total = self.model.size_bytes;
        if self.is_installed(root) {
            progress(total, total);
            return Ok(());
        }
        let dir = model_dir(root, self.model);
        fs::create_dir_all(&dir).map_err(disk)?;
        remove_file(&dir.join(self.marker))?;
        let mut bytes_before = 0;
        for spec in self.files {
            if !file_matches(&dir.join(spec.id), spec) {
                download_file(
                    &dir,
                    spec,
                    spec.id,
                    &mut |done, _| progress(bytes_before + done, total),
                    cancel,
                )?;
            }
            bytes_before += spec.size_bytes;
        }
        fs::write(dir.join(self.marker), self.model.sha256).map_err(disk)?;
        progress(total, total);
        tracing::info!(model = self.model.id, "model installed");
        Ok(())
    }
}

/// Whether `path` is the file `spec` pins: its size and SHA-256.
pub fn file_matches(path: &Path, spec: &ModelSpec) -> bool {
    if fs::metadata(path).map(|m| m.len()).ok() != Some(spec.size_bytes) {
        return false;
    }
    sha256_file(path, Sha256::new(), &AtomicBool::new(false)).is_ok_and(|hash| hash == spec.sha256)
}

/// Deletes the unpacked model and any partial download.
pub fn remove(root: &Path, spec: &ModelSpec) -> Result<(), ModelError> {
    remove_dir(&model_dir(root, spec))?;
    remove_dir(&unpack_path(root, spec))?;
    remove_file(&partial_path(root, spec))?;
    remove_file(&validator_path(root, spec))?;
    Ok(())
}

/// Deletes a partial download of `spec` and what it was fetched against.
pub fn remove_partial(root: &Path, spec: &ModelSpec) -> Result<(), ModelError> {
    remove_file(&partial_path(root, spec))?;
    remove_file(&validator_path(root, spec))
}

/// Downloads the archive to `<id>.tar.bz2.incomplete`, whole and with the pinned SHA-256, and
/// returns its path. A size or hash mismatch deletes it and is not retried.
fn fetch(
    root: &Path,
    spec: &ModelSpec,
    progress: &mut dyn FnMut(u64, u64),
    cancel: &AtomicBool,
) -> Result<PathBuf, ModelError> {
    let partial = partial_path(root, spec);
    let validator_file = validator_path(root, spec);
    let total = spec.size_bytes;

    let validator = fs::read_to_string(&validator_file)
        .ok()
        .map(|v| v.trim().to_owned())
        .filter(|v| !v.is_empty());
    let mut have = fs::metadata(&partial).map(|m| m.len()).unwrap_or(0);
    // A partial without a validator, or longer than the package, cannot be resumed.
    if have > 0 && (validator.is_none() || have > total) {
        discard(&partial, &validator_file);
        have = 0;
    }

    let digest = if have == total {
        // Already whole from an earlier run that stopped before unpacking.
        sha256_file(&partial, Sha256::new(), cancel)?
    } else {
        stream_into(
            spec,
            &partial,
            &validator_file,
            validator,
            have,
            progress,
            cancel,
        )?
    };
    if digest != spec.sha256 {
        discard(&partial, &validator_file);
        tracing::error!(
            model = spec.id,
            "package SHA-256 differs from the pinned one"
        );
        return Err(ModelError::Checksum);
    }
    progress(total, total);
    Ok(partial)
}

/// Requests the package (from byte `have` when there is a partial and its validator), appends
/// it to `partial` and returns the SHA-256 of the whole file.
fn stream_into(
    spec: &ModelSpec,
    partial: &Path,
    validator_file: &Path,
    validator: Option<String>,
    mut have: u64,
    progress: &mut dyn FnMut(u64, u64),
    cancel: &AtomicBool,
) -> Result<String, ModelError> {
    use reqwest::header::{CONTENT_RANGE, ETAG, HeaderName, IF_RANGE, LAST_MODIFIED, RANGE};

    let total = spec.size_bytes;
    if cancel.load(Ordering::Relaxed) {
        return Err(ModelError::Cancelled);
    }
    let client = reqwest::blocking::Client::builder()
        .timeout(STALL_TIMEOUT)
        .connect_timeout(STALL_TIMEOUT)
        .build()
        .map_err(network)?;
    let mut request = client.get(spec.url);
    if have > 0
        && let Some(validator) = &validator
    {
        request = request
            .header(RANGE, format!("bytes={have}-"))
            .header(IF_RANGE, validator.as_str());
    }
    let mut response = request.send().map_err(network)?;
    let status = response.status();
    let header = |name: HeaderName| {
        response
            .headers()
            .get(name)
            .and_then(|v| v.to_str().ok())
            .map(str::to_owned)
    };
    let etag = header(ETAG);
    let mut hasher = Sha256::new();

    if have > 0 && status == reqwest::StatusCode::PARTIAL_CONTENT {
        // A 206 for another range or another version of the file drops the partial.
        let range_ok =
            header(CONTENT_RANGE).is_some_and(|r| content_range_matches(&r, have, total));
        let etag_ok = match (&etag, &validator) {
            (Some(new), Some(old)) => new == old,
            _ => true,
        };
        if !range_ok || !etag_ok {
            discard(partial, validator_file);
            return Err(ModelError::Network(
                "the server could not resume the download; try again to start over".into(),
            ));
        }
        hasher = hash_file(partial, hasher, cancel)?;
    } else if status == reqwest::StatusCode::OK {
        // The whole file is coming: start over against its validator.
        have = 0;
        discard(partial, validator_file);
        if let Some(length) = response.content_length()
            && length != total
        {
            tracing::error!(
                model = spec.id,
                length,
                total,
                "package size changed upstream"
            );
            return Err(ModelError::Checksum);
        }
        if let Some(v) = etag.or_else(|| header(LAST_MODIFIED)) {
            fs::write(validator_file, v).map_err(disk)?;
        }
    } else if have > 0 && status == reqwest::StatusCode::RANGE_NOT_SATISFIABLE {
        // The partial does not fit the file the server has: it would be refused on every retry.
        discard(partial, validator_file);
        return Err(ModelError::Network(
            "the server could not resume the download; try again to start over".into(),
        ));
    } else {
        tracing::warn!(model = spec.id, url = spec.url, %status, "the server did not give the file");
        let missing = [401, 403, 404, 410].contains(&status.as_u16());
        return Err(if missing {
            ModelError::Unavailable(format!("the server answered {status}"))
        } else {
            ModelError::Network(format!("the server answered {status}"))
        });
    }

    let mut out = OpenOptions::new()
        .create(true)
        .append(true)
        .open(partial)
        .map_err(disk)?;
    let mut buf = vec![0u8; CHUNK];
    let mut last_report: Option<Instant> = None;
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err(ModelError::Cancelled);
        }
        let n = match response.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(ModelError::Network(e.to_string())),
        };
        if have + n as u64 > total {
            drop(out);
            discard(partial, validator_file);
            tracing::error!(model = spec.id, "package is longer than pinned");
            return Err(ModelError::Checksum);
        }
        hasher.update(&buf[..n]);
        out.write_all(&buf[..n]).map_err(disk)?;
        have += n as u64;
        if last_report.is_none_or(|t| t.elapsed() >= PROGRESS_EVERY) {
            progress(have, total);
            last_report = Some(Instant::now());
        }
    }
    // On the disk before its hash is trusted: the file is checked by size alone from here on.
    out.sync_all().map_err(disk)?;
    if have < total {
        // Kept for a resume.
        return Err(ModelError::Network(format!(
            "the download ended early ({have} of {total} bytes)"
        )));
    }
    Ok(hex(&hasher.finalize()))
}

/// `Content-Range` (`bytes <start>-<end>/<size>`) starts at `start`, and names `total` as the
/// size when it names one.
fn content_range_matches(value: &str, start: u64, total: u64) -> bool {
    let Some(rest) = value.trim().strip_prefix("bytes ") else {
        return false;
    };
    let Some((range, size)) = rest.split_once('/') else {
        return false;
    };
    let Some((first, _)) = range.split_once('-') else {
        return false;
    };
    first.trim().parse::<u64>().ok() == Some(start)
        && (size.trim() == "*" || size.trim().parse::<u64>().ok() == Some(total))
}

/// Feeds the file at `path` into `hasher`.
fn hash_file(path: &Path, mut hasher: Sha256, cancel: &AtomicBool) -> Result<Sha256, ModelError> {
    let mut file = File::open(path).map_err(disk)?;
    let mut buf = vec![0u8; 1 << 20];
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err(ModelError::Cancelled);
        }
        let n = file.read(&mut buf).map_err(disk)?;
        if n == 0 {
            return Ok(hasher);
        }
        hasher.update(&buf[..n]);
    }
}

/// The lowercase hex SHA-256 of the file at `path`, read whole.
pub(crate) fn sha256_of(path: &Path) -> Result<String, ModelError> {
    sha256_file(path, Sha256::new(), &AtomicBool::new(false))
}

/// The lowercase hex SHA-256 of `path`, stopping early once `cancel` is set.
fn sha256_file(path: &Path, hasher: Sha256, cancel: &AtomicBool) -> Result<String, ModelError> {
    Ok(hex(&hash_file(path, hasher, cancel)?.finalize()))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Unpacks `archive` beside the model folder, marks it with the package's hash and moves its
/// one top-level folder into place. Until that last step an earlier package stays as it was.
fn install(
    root: &Path,
    spec: &ModelSpec,
    loaded: &Shared,
    archive: &Path,
    cancel: &AtomicBool,
) -> Result<(), ModelError> {
    let staging = unpack_path(root, spec);
    remove_dir(&staging)?;
    fs::create_dir_all(&staging).map_err(disk)?;
    let result = unpack_into(archive, &staging, cancel).and_then(|()| {
        let inner = package_folder(&staging)?;
        if !spec.has_files(&inner) {
            return Err(ModelError::Disk(
                "the package does not hold the model's files".into(),
            ));
        }
        fs::write(inner.join(PACKAGE_HASH_FILE), format!("{}\n", spec.sha256)).map_err(disk)?;
        // The folder's name alone says the model is in, so its files are on the disk before it.
        sync_files(&inner).map_err(disk)?;
        let dest = model_dir(root, spec);
        if !dest.exists() {
            return fs::rename(&inner, &dest).map_err(disk);
        }
        // Moved aside whole, so a file still in use on Windows leaves the earlier package working.
        let aside = staging.join(".before");
        loaded.while_let_go(&dest, || {
            fs::rename(&dest, &aside).map_err(disk)?;
            fs::rename(&inner, &dest).map_err(|error| {
                let _ = fs::rename(&aside, &dest);
                disk(error)
            })
        })
    });
    let _ = fs::remove_dir_all(&staging);
    result
}

/// Has the disk store every file under `dir`.
fn sync_files(dir: &Path) -> io::Result<()> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let kind = entry.file_type()?;
        if kind.is_dir() {
            sync_files(&entry.path())?;
        } else if kind.is_file() {
            // Windows syncs only a file opened for writing.
            File::options()
                .read(true)
                .write(cfg!(windows))
                .open(entry.path())?
                .sync_all()?;
        }
    }
    Ok(())
}

/// Unpacks the `.tar.bz2` at `archive` into `dest`.
fn unpack_into(archive: &Path, dest: &Path, cancel: &AtomicBool) -> Result<(), ModelError> {
    let file = File::open(archive).map_err(disk)?;
    let reader = CancelRead {
        inner: io::BufReader::new(file),
        cancel,
    };
    let mut tar = tar::Archive::new(bzip2::read::BzDecoder::new(reader));
    tar.unpack(dest).map_err(|e| {
        if cancel.load(Ordering::Relaxed) {
            ModelError::Cancelled
        } else {
            ModelError::Disk(format!("unpacking failed: {e}"))
        }
    })
}

/// The package's one top-level folder in `staging`, or `staging` itself when it has none.
fn package_folder(staging: &Path) -> Result<PathBuf, ModelError> {
    let entries: Vec<fs::DirEntry> = fs::read_dir(staging)
        .map_err(disk)?
        .collect::<Result<_, _>>()
        .map_err(disk)?;
    if let [only] = entries.as_slice()
        && only.file_type().map_err(disk)?.is_dir()
    {
        return Ok(only.path());
    }
    Ok(staging.to_path_buf())
}

/// A reader that fails once `cancel` is set.
struct CancelRead<'a, R> {
    inner: R,
    cancel: &'a AtomicBool,
}

impl<R: Read> Read for CancelRead<'_, R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.cancel.load(Ordering::Relaxed) {
            return Err(io::Error::other("cancelled"));
        }
        self.inner.read(buf)
    }
}

/// Deletes a partial download and its validator.
fn discard(partial: &Path, validator: &Path) {
    let _ = fs::remove_file(partial);
    let _ = fs::remove_file(validator);
}

fn remove_dir(path: &Path) -> Result<(), ModelError> {
    match fs::remove_dir_all(path) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => Err(disk(e)),
        _ => Ok(()),
    }
}

fn remove_file(path: &Path) -> Result<(), ModelError> {
    match fs::remove_file(path) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => Err(disk(e)),
        _ => Ok(()),
    }
}

fn disk(e: io::Error) -> ModelError {
    ModelError::Disk(e.to_string())
}

fn network(e: reqwest::Error) -> ModelError {
    ModelError::Network(e.to_string())
}

#[cfg(test)]
mod tests;
