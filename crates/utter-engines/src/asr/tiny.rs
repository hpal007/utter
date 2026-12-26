//! TinyASR-Utter (speech.md, "TinyASR-Utter"): a helper program of its own, as its code
//! and weights are GPL-3.0 and Utter's are not. The program comes in the model's package and is
//! not in this repo. Audio goes to its stdin and text comes back on its stdout; it ends when its
//! stdin closes, so it never outlives the app.

use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{ChildStdin, ChildStdout, Command, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use super::{AsrError, SAMPLE_RATE};
use crate::process_tree::Tree;

/// The helper program in the model's folder.
const PROGRAM: &str = if cfg!(windows) {
    "tinyasr-helper.exe"
} else {
    "tinyasr-helper"
};
/// The files the model's folder needs: the program, the English pack, the Hindi pack (which also
/// writes the English inside Hindi speech) and its speech detection.
pub const TINY_FILES: [&str; 4] = [PROGRAM, "en.tzf", "hi.tzf", "silero_vad.onnx"];

/// How long the helper may take to load its models: a second or so, but far longer the first time,
/// while the OS checks a program it has not run before.
const READY_LIMIT: Duration = Duration::from_secs(60);
/// How long a read may take beyond its audio's own length, of which it needs a small part.
const READ_SLACK: Duration = Duration::from_secs(10);

/// TinyASR, loaded: one read at a time, each a small part of the audio's length.
pub(super) struct Tiny {
    model_dir: PathBuf,
    threads: u32,
    ready_limit: Duration,
    read_slack: Duration,
    /// `None` after a read failed. The next read starts it again, as it does one that has ended.
    program: Mutex<Option<Program>>,
}

/// The running helper, stopped when dropped; on Windows also when the app's process ends, however
/// it ends.
struct Program {
    tree: Tree,
    /// Requests for the thread that holds the helper's pipes, and its answers in turn, the first
    /// being "ready". A pipe has no time limit of its own, so only that thread waits on one.
    requests: Sender<Vec<u8>>,
    answers: Receiver<Result<String, String>>,
}

impl Drop for Program {
    fn drop(&mut self) {
        self.tree.kill();
    }
}

impl Tiny {
    /// Starts the helper in `model_dir` with `threads` CPU threads and waits for its models.
    pub(super) fn load(model_dir: &Path, threads: u32) -> Result<Self, AsrError> {
        Self::load_within(model_dir, threads, READY_LIMIT, READ_SLACK)
    }

    fn load_within(
        model_dir: &Path,
        threads: u32,
        ready_limit: Duration,
        read_slack: Duration,
    ) -> Result<Self, AsrError> {
        let fail = |why: &str| AsrError::Load(format!("{} ({why})", model_dir.display()));
        // The folder's program is run, so only one unpacked from a package whose SHA-256 matched.
        if !model_dir.join(crate::models::PACKAGE_HASH_FILE).is_file() {
            return Err(fail("not unpacked from a checked download"));
        }
        let started = Instant::now();
        let program = Program::start(model_dir, threads, ready_limit).map_err(|why| fail(&why))?;
        tracing::info!(
            model = %model_dir.display(),
            threads,
            seconds = started.elapsed().as_secs_f64(),
            "speech model loaded (TinyASR helper)"
        );
        Ok(Self {
            model_dir: model_dir.to_path_buf(),
            threads,
            ready_limit,
            read_slack,
            program: Mutex::new(Some(program)),
        })
    }

    /// The text of `samples`, listening for `hotwords` (each after a tab, as
    /// [`utter_core::dictionary::hotwords::hotwords_line`] writes them); `Err` with why when the
    /// helper failed.
    pub(super) fn read(
        &self,
        samples: &[f32],
        language: &str,
        hotwords: &str,
    ) -> Result<String, String> {
        let mut slot = self.program.lock().unwrap_or_else(PoisonError::into_inner);
        let running = slot
            .take()
            .and_then(|mut program| program.is_running().then_some(program));
        let program = match running {
            Some(program) => program,
            None => Program::start(&self.model_dir, self.threads, self.ready_limit)?,
        };
        let limit = self.read_slack
            + Duration::from_secs_f64(samples.len() as f64 / f64::from(SAMPLE_RATE));
        let text = program.read(samples, pack(language), hotwords, limit)?;
        *slot = Some(program);
        Ok(text)
    }
}

/// The pack that reads `language`. Detect takes the Hindi one: it writes English in Latin letters
/// too, and read mixed speech better than choosing a pack for each recording did.
fn pack(language: &str) -> &'static str {
    if language == "en" { "en" } else { "hi" }
}

impl Program {
    fn start(model_dir: &Path, threads: u32, limit: Duration) -> Result<Self, String> {
        let mut command = Command::new(model_dir.join(PROGRAM));
        command
            .arg(model_dir)
            .arg(threads.max(1).to_string())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped());
        let mut tree = Tree::spawn(&mut command)
            .map_err(|e| format!("the TinyASR helper could not start: {e}"))?;
        let pipes = (tree.child().stdin.take(), tree.child().stdout.take());
        let (Some(stdin), Some(stdout)) = pipes else {
            tree.kill();
            return Err("the TinyASR helper has no stdin or stdout".into());
        };
        let (requests, asked) = mpsc::channel();
        let (answer, answers) = mpsc::channel();
        let program = Self {
            tree,
            requests,
            answers,
        };
        std::thread::Builder::new()
            .name("utter-tinyasr".into())
            .spawn(move || talk(stdin, BufReader::new(stdout), &asked, &answer))
            .map_err(|e| format!("no thread for the TinyASR helper: {e}"))?;
        match program.answer(limit)?.as_str() {
            "ready" => Ok(program),
            other => Err(format!(
                "the TinyASR helper said \"{other}\", not \"ready\""
            )),
        }
    }

    fn is_running(&mut self) -> bool {
        matches!(self.tree.try_wait(), Ok(None))
    }

    /// The text of `samples`; `Err` when the helper failed or gave none within `limit`. After an
    /// `Err` the program is dropped, which stops it.
    fn read(
        &self,
        samples: &[f32],
        pack: &str,
        hotwords: &str,
        limit: Duration,
    ) -> Result<String, String> {
        let mut request = format!("{pack} {}{hotwords}\n", samples.len()).into_bytes();
        request.extend(samples.iter().flat_map(|s| s.to_le_bytes()));
        // Refused only once the thread has ended, whose last answer then says why.
        let _ = self.requests.send(request);
        self.answer(limit)
    }

    /// The helper's next answer, waited for at most `limit`.
    fn answer(&self, limit: Duration) -> Result<String, String> {
        self.answers
            .recv_timeout(limit)
            .unwrap_or_else(|error| match error {
                RecvTimeoutError::Timeout => Err(format!(
                    "the TinyASR helper gave no answer in {:.0} s and was stopped",
                    limit.as_secs_f64()
                )),
                RecvTimeoutError::Disconnected => Err(STOPPED.into()),
            })
    }
}

/// Why there is no answer from a helper that has ended.
const STOPPED: &str = "the TinyASR helper stopped (its reason is on stderr)";

/// Holds the helper's pipes: passes on its first line, then writes each request and passes on the
/// line it answers with, until one fails or the program is dropped.
fn talk(
    mut stdin: ChildStdin,
    mut stdout: BufReader<ChildStdout>,
    asked: &Receiver<Vec<u8>>,
    answer: &Sender<Result<String, String>>,
) {
    let mut heard = line(&mut stdout);
    loop {
        let failed = heard.is_err();
        if answer.send(heard).is_err() || failed {
            return;
        }
        let Ok(request) = asked.recv() else {
            return;
        };
        heard = stdin
            .write_all(&request)
            .and_then(|()| stdin.flush())
            .map_err(|e| format!("the TinyASR helper took no audio: {e}"))
            .and_then(|()| line(&mut stdout));
    }
}

/// The helper's next line; `Err` once it has stopped.
fn line(stdout: &mut BufReader<ChildStdout>) -> Result<String, String> {
    let mut line = String::new();
    match stdout.read_line(&mut line) {
        Ok(0) => Err(STOPPED.into()),
        Ok(_) => Ok(line.trim().to_owned()),
        Err(e) => Err(format!(
            "the TinyASR helper's answer could not be read: {e}"
        )),
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn only_english_takes_the_english_pack() {
        assert_eq!(pack("en"), "en");
        assert_eq!(pack("hi"), "hi");
        assert_eq!(pack("auto"), "hi");
    }

    /// A helper that ends after its first answer: the next read starts it again, rather than
    /// lose what was said.
    #[cfg(unix)]
    #[test]
    fn a_helper_that_ended_is_started_again() {
        use std::os::unix::fs::PermissionsExt;

        let dir =
            std::env::temp_dir().join(format!("utter-engines-tiny-ended-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(crate::models::PACKAGE_HASH_FILE), "").unwrap();
        let program = dir.join(PROGRAM);
        std::fs::write(&program, "#!/bin/sh\necho ready\nread -r _\necho heard\n").unwrap();
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();

        let tiny = Tiny::load(&dir, 1).unwrap();
        assert_eq!(tiny.read(&[], "en", "").unwrap(), "heard");
        let ended =
            |slot: &mut Option<Program>| slot.as_mut().unwrap().tree.child().wait().unwrap();
        ended(&mut tiny.program.lock().unwrap());
        assert_eq!(tiny.read(&[], "en", "").unwrap(), "heard");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A helper that ends mid-read gives no words and says why, so it is not taken for silence.
    #[cfg(unix)]
    #[test]
    fn a_read_that_failed_is_told_from_silence() {
        use super::super::whole::{Purpose, Whole};
        use std::os::unix::fs::PermissionsExt;

        let dir =
            std::env::temp_dir().join(format!("utter-engines-tiny-failed-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(crate::models::PACKAGE_HASH_FILE), "").unwrap();
        let program = dir.join(PROGRAM);
        let read = |script: &str| {
            std::fs::write(&program, script).unwrap();
            std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
            let whole = Whole::load_tiny(&dir, 1).unwrap();
            let none = super::super::Hotwords::none();
            whole.read(&[0.1; 1600], "auto", &none, Purpose::Dictation)
        };
        let failed = read("#!/bin/sh\necho ready\nread -r _\n");
        assert_eq!(failed.text, "");
        assert!(failed.failed.is_some());
        let silent = read("#!/bin/sh\necho ready\nread -r _\necho\n");
        assert_eq!(silent, super::super::Heard::default());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A helper that hangs, taking no audio and giving no answer, is stopped once its time is up,
    /// and the next read starts it again.
    #[cfg(unix)]
    #[test]
    fn a_helper_that_hangs_is_stopped_and_started_again() {
        use std::os::unix::fs::PermissionsExt;

        let dir =
            std::env::temp_dir().join(format!("utter-engines-tiny-hangs-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(crate::models::PACKAGE_HASH_FILE), "").unwrap();
        let program = dir.join(PROGRAM);
        let script = |text: &str| {
            std::fs::write(&program, text).unwrap();
            std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
        };
        let slack = Duration::from_millis(300);
        script("#!/bin/sh\necho ready\nexec sleep 30\n");
        let tiny = Tiny::load_within(&dir, 1, READY_LIMIT, slack).unwrap();
        // More than a pipe holds, so the write is what hangs.
        let started = Instant::now();
        let why = tiny.read(&[0.0; 32_000], "en", "").unwrap_err();
        assert!(why.contains("gave no answer"), "{why}");
        assert!(started.elapsed() < Duration::from_secs(10));

        script("#!/bin/sh\necho ready\nread -r _\necho heard\n");
        assert_eq!(tiny.read(&[], "en", "").unwrap(), "heard");

        script("#!/bin/sh\nexec sleep 30\n");
        assert!(Tiny::load_within(&dir, 1, slack, slack).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_folder_not_from_a_checked_download_is_never_run() {
        let dir = std::env::temp_dir().join(format!("utter-engines-tiny-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let err = Tiny::load(&dir, 1).map(|_| ()).unwrap_err();
        assert!(err.to_string().contains("checked download"), "{err}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
