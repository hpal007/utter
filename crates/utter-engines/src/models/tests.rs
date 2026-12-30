//! The downloader against a local HTTP server serving a small package built here.

#![allow(clippy::unwrap_used)]

use super::*;
use std::io::{BufRead, BufReader};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::AtomicUsize;
use std::sync::{Arc, Mutex};
use std::thread;

const ETAG: &str = "\"v1\"";

/// How the test server misbehaves.
#[derive(Clone, Copy, PartialEq)]
enum Mode {
    /// Honours `Range` when `If-Range` matches its ETag.
    Normal,
    /// Answers a range request with a 206 for the wrong range.
    WrongRange,
    /// Answers every request with this status and no file.
    Refuses(&'static str),
}

/// A served package and the requests the server saw.
struct Server {
    url: String,
    requests: Arc<Mutex<Vec<String>>>,
}

fn serve(body: Vec<u8>, mode: Mode) -> Server {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/pkg.tar.bz2", listener.local_addr().unwrap());
    let requests = Arc::new(Mutex::new(Vec::new()));
    let seen = Arc::clone(&requests);
    let body = Arc::new(body);
    thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(stream) = stream else { continue };
            let body = Arc::clone(&body);
            let seen = Arc::clone(&seen);
            thread::spawn(move || respond(stream, &body, mode, &seen));
        }
    });
    Server { url, requests }
}

fn respond(mut stream: TcpStream, body: &[u8], mode: Mode, seen: &Mutex<Vec<String>>) {
    let mut reader = BufReader::new(stream.try_clone().unwrap());
    let mut head = String::new();
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
            break;
        }
        head.push_str(&line);
    }
    seen.lock().unwrap().push(head.clone());
    if let Mode::Refuses(status) = mode {
        let header = format!("HTTP/1.1 {status}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
        let _ = stream.write_all(header.as_bytes());
        return;
    }
    let lower = head.to_ascii_lowercase();
    let value = |name: &str| {
        lower
            .lines()
            .find_map(|l| l.strip_prefix(name))
            .map(|v| v.trim().to_owned())
    };
    let range_start = value("range:")
        .and_then(|r| r.strip_prefix("bytes=").map(str::to_owned))
        .and_then(|r| r.trim_end_matches('-').parse::<usize>().ok());
    let if_range_ok = value("if-range:").as_deref() == Some(&ETAG.to_ascii_lowercase());
    let total = body.len();
    let (status, extra, slice) = match range_start {
        Some(start) if if_range_ok && start < total => {
            let claimed = if mode == Mode::WrongRange { 0 } else { start };
            (
                "206 Partial Content",
                format!("Content-Range: bytes {claimed}-{}/{total}\r\n", total - 1),
                &body[start..],
            )
        }
        _ => ("200 OK", String::new(), body),
    };
    let header = format!(
        "HTTP/1.1 {status}\r\nContent-Length: {}\r\nETag: {ETAG}\r\n{extra}Connection: close\r\n\r\n",
        slice.len()
    );
    if stream.write_all(header.as_bytes()).is_err() {
        return;
    }
    // In pieces, so a cancel lands mid-body.
    for piece in slice.chunks(64 * 1024) {
        if stream.write_all(piece).is_err() {
            return;
        }
        thread::sleep(Duration::from_millis(2));
    }
}

/// A `.tar.bz2` shaped like a sherpa-onnx Nemotron package, about 1 MB.
fn package() -> Vec<u8> {
    let mut noise = Vec::with_capacity(1 << 20);
    let mut x: u32 = 0x1234_5678;
    for _ in 0..(1 << 20) {
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        noise.push(x as u8);
    }
    packed(&[
        ("pkg/encoder.int8.onnx", &noise),
        ("pkg/decoder.int8.onnx", b"decoder"),
        ("pkg/joiner.int8.onnx", b"joiner"),
        ("pkg/tokens.txt", b"<blk> 0\n"),
        ("pkg/test_wavs/README", b"none"),
    ])
}

/// `files` as a `.tar.bz2`.
fn packed(files: &[(&str, &[u8])]) -> Vec<u8> {
    let encoder = bzip2::write::BzEncoder::new(Vec::new(), bzip2::Compression::new(1));
    let mut tar = tar::Builder::new(encoder);
    for (path, data) in files {
        let mut header = tar::Header::new_gnu();
        header.set_entry_type(tar::EntryType::Regular);
        header.set_size(data.len() as u64);
        header.set_mode(0o644);
        tar.append_data(&mut header, path, *data).unwrap();
    }
    tar.into_inner().unwrap().finish().unwrap()
}

fn leak(s: String) -> &'static str {
    Box::leak(s.into_boxed_str())
}

fn spec_for(url: &str, body: &[u8]) -> ModelSpec {
    ModelSpec {
        id: "test-model",
        label: "Test",
        detail: "",
        url: leak(url.to_owned()),
        sha256: leak(hex(&Sha256::digest(body))),
        size_bytes: body.len() as u64,
        chunk_ms: 560,
    }
}

/// A fresh, empty folder under the system's temp folder.
fn temp_root(name: &str) -> PathBuf {
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let dir = std::env::temp_dir().join(format!(
        "utter-engines-{name}-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn downloads_checks_and_unpacks() {
    let body = package();
    let server = serve(body.clone(), Mode::Normal);
    let spec = spec_for(&server.url, &body);
    let root = temp_root("full");
    let mut reports = Vec::new();

    download(
        &root,
        &spec,
        &Shared::default(),
        &mut |n, t| reports.push((n, t)),
        &AtomicBool::new(false),
    )
    .unwrap();

    assert!(is_installed(&root, &spec));
    let dir = model_dir(&root, &spec);
    assert_eq!(
        fs::read(dir.join("encoder.int8.onnx")).unwrap().len(),
        1 << 20
    );
    assert!(dir.join("test_wavs/README").is_file());
    assert_eq!(
        fs::read_to_string(dir.join(PACKAGE_HASH_FILE))
            .unwrap()
            .trim(),
        spec.sha256
    );
    assert!(!partial_path(&root, &spec).exists());
    assert!(!validator_path(&root, &spec).exists());
    assert!(!unpack_path(&root, &spec).exists());
    assert_eq!(reports.last(), Some(&(spec.size_bytes, spec.size_bytes)));
    assert!(reports.windows(2).all(|w| w[0].0 <= w[1].0));

    // Installed: no second request.
    download(
        &root,
        &spec,
        &Shared::default(),
        &mut |_, _| {},
        &AtomicBool::new(false),
    )
    .unwrap();
    assert_eq!(server.requests.lock().unwrap().len(), 1);

    remove(&root, &spec).unwrap();
    assert!(!is_installed(&root, &spec));
    assert!(!dir.exists());
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn resumes_a_partial_download() {
    let body = package();
    let server = serve(body.clone(), Mode::Normal);
    let spec = spec_for(&server.url, &body);
    let root = temp_root("resume");
    let half = body.len() / 2;
    fs::write(partial_path(&root, &spec), &body[..half]).unwrap();
    fs::write(validator_path(&root, &spec), ETAG).unwrap();
    let mut first = None;

    download(
        &root,
        &spec,
        &Shared::default(),
        &mut |n, _| {
            first.get_or_insert(n);
        },
        &AtomicBool::new(false),
    )
    .unwrap();

    assert!(is_installed(&root, &spec));
    let requests = server.requests.lock().unwrap();
    assert_eq!(requests.len(), 1);
    let request = requests[0].to_ascii_lowercase();
    assert!(
        request.contains(&format!("range: bytes={half}-")),
        "{request}"
    );
    assert!(request.contains("if-range: \"v1\""), "{request}");
    assert!(first.is_some_and(|n| n > half as u64));
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn a_changed_file_restarts_from_the_beginning() {
    let body = package();
    let server = serve(body.clone(), Mode::Normal);
    let spec = spec_for(&server.url, &body);
    let root = temp_root("stale");
    // Bytes of another version, fetched against another ETag: the server sends the whole file.
    fs::write(partial_path(&root, &spec), vec![0u8; 1000]).unwrap();
    fs::write(validator_path(&root, &spec), "\"v0\"").unwrap();

    download(
        &root,
        &spec,
        &Shared::default(),
        &mut |_, _| {},
        &AtomicBool::new(false),
    )
    .unwrap();

    assert!(is_installed(&root, &spec));
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn a_file_the_host_does_not_have_is_unavailable_and_other_refusals_are_network_failures() {
    let body = package();
    for (status, missing) in [
        ("401 Unauthorized", true),
        ("404 Not Found", true),
        ("503 Service Unavailable", false),
    ] {
        let server = serve(body.clone(), Mode::Refuses(status));
        let spec = spec_for(&server.url, &body);
        let root = temp_root("refused");
        let result = download(
            &root,
            &spec,
            &Shared::default(),
            &mut |_, _| {},
            &AtomicBool::new(false),
        );
        if missing {
            assert!(
                matches!(&result, Err(ModelError::Unavailable(said))
                    if *said == format!("the server answered {status}")),
                "{result:?}"
            );
        } else {
            assert!(matches!(result, Err(ModelError::Network(_))), "{result:?}");
        }
        assert!(!is_installed(&root, &spec));
        let _ = fs::remove_dir_all(&root);
    }
}

#[test]
fn a_wrong_content_range_drops_the_partial() {
    let body = package();
    let server = serve(body.clone(), Mode::WrongRange);
    let spec = spec_for(&server.url, &body);
    let root = temp_root("wrong-range");
    fs::write(partial_path(&root, &spec), &body[..1000]).unwrap();
    fs::write(validator_path(&root, &spec), ETAG).unwrap();

    let result = download(
        &root,
        &spec,
        &Shared::default(),
        &mut |_, _| {},
        &AtomicBool::new(false),
    );

    assert!(matches!(result, Err(ModelError::Network(_))), "{result:?}");
    assert!(!partial_path(&root, &spec).exists());
    assert!(!validator_path(&root, &spec).exists());
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn a_partial_the_server_cannot_resume_is_dropped() {
    let body = package();
    let server = serve(body.clone(), Mode::Refuses("416 Range Not Satisfiable"));
    let spec = spec_for(&server.url, &body);
    let root = temp_root("unsatisfiable");
    fs::write(partial_path(&root, &spec), &body[..1000]).unwrap();
    fs::write(validator_path(&root, &spec), ETAG).unwrap();

    let result = download(
        &root,
        &spec,
        &Shared::default(),
        &mut |_, _| {},
        &AtomicBool::new(false),
    );

    assert!(matches!(result, Err(ModelError::Network(_))), "{result:?}");
    assert!(!partial_path(&root, &spec).exists());
    assert!(!validator_path(&root, &spec).exists());
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn a_checksum_mismatch_deletes_the_download() {
    let body = package();
    let server = serve(body.clone(), Mode::Normal);
    let spec = ModelSpec {
        sha256: "0000000000000000000000000000000000000000000000000000000000000000",
        ..spec_for(&server.url, &body)
    };
    let root = temp_root("checksum");

    let result = download(
        &root,
        &spec,
        &Shared::default(),
        &mut |_, _| {},
        &AtomicBool::new(false),
    );

    assert!(matches!(result, Err(ModelError::Checksum)), "{result:?}");
    assert!(!partial_path(&root, &spec).exists());
    assert!(!model_dir(&root, &spec).exists());
    assert!(!is_installed(&root, &spec));
    // No retry.
    assert_eq!(server.requests.lock().unwrap().len(), 1);
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn a_size_mismatch_stops_before_the_body() {
    let body = package();
    let server = serve(body.clone(), Mode::Normal);
    let spec = ModelSpec {
        size_bytes: body.len() as u64 + 1,
        ..spec_for(&server.url, &body)
    };
    let root = temp_root("size");

    let result = download(
        &root,
        &spec,
        &Shared::default(),
        &mut |_, _| {},
        &AtomicBool::new(false),
    );

    assert!(matches!(result, Err(ModelError::Checksum)), "{result:?}");
    assert!(!partial_path(&root, &spec).exists());
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn cancelling_stops_and_keeps_the_partial() {
    let body = package();
    let server = serve(body.clone(), Mode::Normal);
    let spec = spec_for(&server.url, &body);
    let root = temp_root("cancel");
    let cancel = AtomicBool::new(false);

    let result = download(
        &root,
        &spec,
        &Shared::default(),
        &mut |_, _| cancel.store(true, Ordering::Relaxed),
        &cancel,
    );

    assert!(matches!(result, Err(ModelError::Cancelled)), "{result:?}");
    let kept = fs::metadata(partial_path(&root, &spec)).unwrap().len();
    assert!(kept > 0 && kept < spec.size_bytes, "{kept}");
    assert!(!is_installed(&root, &spec));

    // The next run resumes and finishes.
    download(
        &root,
        &spec,
        &Shared::default(),
        &mut |_, _| {},
        &AtomicBool::new(false),
    )
    .unwrap();
    assert!(is_installed(&root, &spec));
    let requests = server.requests.lock().unwrap();
    assert!(
        requests[1]
            .to_ascii_lowercase()
            .contains(&format!("range: bytes={kept}-"))
    );
    drop(requests);
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn reads_content_range() {
    assert!(content_range_matches("bytes 100-199/200", 100, 200));
    assert!(content_range_matches("bytes 100-199/*", 100, 200));
    assert!(!content_range_matches("bytes 0-199/200", 100, 200));
    assert!(!content_range_matches("bytes 100-199/300", 100, 200));
    assert!(!content_range_matches("items 100-199/200", 100, 200));
}

#[test]
fn the_catalog_is_well_formed() {
    // Listed first because it is the recommended one.
    assert_eq!(CATALOG[0].id, "tinyasr-utter");
    for spec in CATALOG {
        assert_eq!(super::spec(spec.id), Some(spec));
        assert_eq!(spec.sha256.len(), 64);
        assert!(
            spec.url.ends_with(".tar.bz2") && !spec.url.contains(' '),
            "{}",
            spec.url
        );
    }
    assert!(super::spec("parakeet").is_none());
}

#[test]
fn an_english_model_reads_english_whatever_the_setting() {
    let english = super::spec("nemotron-en-1120ms").expect("in the catalog");
    assert!(english.is_english_only());
    assert_eq!(english.language("auto"), "en");
    assert_eq!(english.language("en"), "en");
    let multilingual = super::spec("nemotron-3.5-1120ms").expect("in the catalog");
    assert!(!multilingual.is_english_only());
    assert_eq!(multilingual.language("auto"), "auto");
    assert_eq!(multilingual.language("en"), "en");
}

#[test]
fn english_only_runs_the_english_model_of_the_same_steps_once_downloaded() {
    let multilingual = super::spec("nemotron-3.5-1120ms").expect("in the catalog");
    let english = super::spec("nemotron-en-1120ms").expect("in the catalog");
    assert_eq!(
        multilingual.english_counterpart("en").map(|s| s.id),
        Some(english.id)
    );
    assert!(multilingual.english_counterpart("auto").is_none());
    assert!(english.english_counterpart("en").is_none());
    // TinyASR-Utter has an English pack of its own.
    let tiny = super::spec("tinyasr-utter").expect("in the catalog");
    assert!(tiny.is_tiny() && tiny.reads_whole() && !tiny.is_english_only());
    assert_eq!(tiny.language("auto"), "auto");
    assert!(tiny.english_counterpart("en").is_none());

    let root = temp_root("english-only");
    assert_eq!(for_dictation(&root, multilingual, "en").id, multilingual.id);
    let dir = model_dir(&root, english);
    fs::create_dir_all(&dir).unwrap();
    for file in [
        "encoder.int8.onnx",
        "decoder.int8.onnx",
        "joiner.int8.onnx",
        "tokens.txt",
    ] {
        fs::write(dir.join(file), "").unwrap();
    }
    fs::write(dir.join(PACKAGE_HASH_FILE), english.sha256).unwrap();
    assert_eq!(for_dictation(&root, multilingual, "en").id, english.id);
    assert_eq!(
        for_dictation(&root, multilingual, "auto").id,
        multilingual.id
    );
    assert_eq!(for_dictation(&root, english, "auto").id, english.id);
    let _ = fs::remove_dir_all(&root);
}

/// A model of several files is installed once each is in and the folder is marked; a file
/// already there and whole is kept rather than downloaded again.
#[test]
fn a_model_of_several_files_fetches_only_what_is_missing() {
    let (kept, fetched) = (b"already here".to_vec(), package());
    let server = serve(fetched.clone(), Mode::Normal);
    let file = |id, body: &[u8]| ModelSpec {
        id,
        ..spec_for(&server.url, body)
    };
    let files = [file("kept.bin", &kept), file("fetched.bin", &fetched)];
    let model = ModelSpec {
        id: "several",
        sha256: "a-commit",
        size_bytes: files.iter().map(|f| f.size_bytes).sum(),
        ..files[0]
    };
    let set = FileSet {
        model: &model,
        files: &files,
        marker: "revision",
    };
    let root = temp_root("several");
    let dir = model_dir(&root, &model);
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("kept.bin"), &kept).unwrap();
    assert!(!set.is_installed(&root));

    let mut last = None;
    let cancel = AtomicBool::new(false);
    set.download(&root, &mut |n, t| last = Some((n, t)), &cancel)
        .unwrap();
    assert!(set.is_installed(&root));
    assert_eq!(last, Some((model.size_bytes, model.size_bytes)));
    assert_eq!(server.requests.lock().unwrap().len(), 1);

    // Files checked against another commit, or one cut short, are not this model.
    fs::write(dir.join("revision"), "another").unwrap();
    assert!(!set.is_installed(&root));
    fs::write(dir.join("revision"), "a-commit").unwrap();
    fs::write(dir.join("fetched.bin"), "short").unwrap();
    assert!(!set.is_installed(&root));
    let _ = fs::remove_dir_all(&root);
}

/// An earlier package that still works stays installed, with the catalog's offered as its update: it
/// is there until the new one takes its place, and after a download that failed or was stopped.
#[test]
fn an_earlier_package_works_until_its_update_is_in() {
    let files: Vec<(String, &[u8])> = crate::asr::TINY_FILES
        .iter()
        .map(|file| (format!("pkg/{file}"), &b"new"[..]))
        .collect();
    let files: Vec<(&str, &[u8])> = files.iter().map(|(p, d)| (p.as_str(), *d)).collect();
    let body = packed(&files);
    let server = serve(body.clone(), Mode::Normal);
    let spec = ModelSpec {
        id: "tinyasr-utter",
        ..spec_for(&server.url, &body)
    };
    let root = temp_root("update");
    let dir = model_dir(&root, &spec);
    fs::create_dir_all(&dir).unwrap();
    for file in crate::asr::TINY_FILES {
        fs::write(dir.join(file), "old").unwrap();
    }
    fs::write(dir.join(PACKAGE_HASH_FILE), "of no package").unwrap();
    assert!(!is_installed(&root, &spec) && !has_update(&root, &spec));
    for (_, earlier) in EARLIER {
        fs::write(dir.join(PACKAGE_HASH_FILE), earlier).unwrap();
        assert!(is_installed(&root, &spec) && has_update(&root, &spec));
    }

    let stopped = AtomicBool::new(true);
    let loaded = Shared::default();
    download(&root, &spec, &loaded, &mut |_, _| {}, &stopped).unwrap_err();
    remove_partial(&root, &spec).unwrap();
    assert!(is_installed(&root, &spec) && has_update(&root, &spec));

    let go = AtomicBool::new(false);
    download(&root, &spec, &loaded, &mut |_, _| {}, &go).unwrap();
    assert!(is_installed(&root, &spec) && !has_update(&root, &spec));
    assert_eq!(fs::read(dir.join("hi.tzf")).unwrap(), b"new");
    assert!(!unpack_path(&root, &spec).exists());
    let _ = fs::remove_dir_all(&root);
}
