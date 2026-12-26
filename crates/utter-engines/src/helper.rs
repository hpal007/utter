//! The `llama-server` helper process that runs the cleanup or meeting-summary model: owned by
//! the app, on a free loopback port it picks itself, started on demand, stopped when its owner
//! finds it idle, and never outliving the app.

mod port;

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use utter_core::models::helper_launch::{self, HelperModel};

use crate::cleanup;

/// How long a starting cleanup helper may take to answer `/health`.
pub const READY_TIMEOUT: Duration = Duration::from_secs(30);
/// How often `/health` is polled while starting.
const POLL: Duration = Duration::from_millis(100);
/// How long one poll of `/health` may take.
const POLL_TIMEOUT: Duration = Duration::from_millis(300);
/// The port a helper is told to listen on: 0, so the OS gives it a free one as it binds, and
/// [`port::listening_ports`] says which. A port picked here could be taken by another process
/// before the helper got to it, and that process would be sent the person's words.
const ANY_PORT: u16 = 0;
/// After a failed start, the same model is not started again for this long, so each dictation
/// does not wait for it in turn.
pub const RETRY_AFTER: Duration = Duration::from_secs(30);

/// Why the helper could not serve.
#[derive(Debug, thiserror::Error)]
pub enum HelperError {
    #[error("the {0} helper is missing at {1}")]
    Missing(&'static str, String),
    #[error("the {0} model file is missing at {1}")]
    ModelMissing(&'static str, String),
    #[error("the {0} helper could not start: {1}")]
    Spawn(&'static str, String),
    #[error("the {0} helper stopped while loading the model")]
    Exited(&'static str),
    #[error("the {0} helper was not ready after {1} s")]
    NotReady(&'static str, u64),
    #[error("the {0} helper failed to start a moment ago: {1}")]
    RecentlyFailed(&'static str, String),
}

/// The state of a helper started with [`Helper::start_or_poll`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Start {
    /// It answers on this port.
    Ready(u16),
    /// It is still loading its model.
    Loading,
}

/// A helper process the app owns.
#[derive(Debug)]
pub struct Helper {
    /// Its role in errors and log lines: "cleanup", "meeting summary".
    name: &'static str,
    /// How long it may take to load a model and answer `/health`.
    ready_timeout: Duration,
    binary: PathBuf,
    /// The helper's command line for a model on a port ([`ANY_PORT`]): `llama-server`'s unless
    /// [`Self::with_arguments`] says otherwise.
    arguments: fn(&HelperModel, u16) -> Vec<String>,
    /// Holds the running helper's pid, so an orphan left by a crash is stopped at the next
    /// launch (macOS).
    pid_file: PathBuf,
    running: Option<RunningHelper>,
    /// The last failed start: its model, when, and why, for [`RETRY_AFTER`].
    failed: Option<(HelperModel, Instant, String)>,
    client: reqwest::blocking::Client,
    /// The app is quitting: [`Self::ensure`] starts no helper, and stops one it is waiting on.
    quitting: Arc<AtomicBool>,
}

/// The running helper process and its state.
#[derive(Debug)]
struct RunningHelper {
    child: Child,
    model: HelperModel,
    last_used: Instant,
    started: Instant,
    /// The port it listens on, once `/health` has answered there.
    ready: Option<u16>,
    /// The Job Object that kills the helper when the app's process ends (Windows).
    #[cfg(windows)]
    _job: crate::process_tree::Job,
}

impl Helper {
    /// The cleanup helper run from `binary`. Stops an orphan left by a crash, if `pid_file`
    /// names one whose executable is `binary`.
    pub fn new(binary: PathBuf, pid_file: PathBuf) -> Self {
        Self::named("cleanup", READY_TIMEOUT, binary, pid_file)
    }

    /// A helper for `name`, which may take `ready_timeout` to load its model, as [`Self::new`].
    pub fn named(
        name: &'static str,
        ready_timeout: Duration,
        binary: PathBuf,
        pid_file: PathBuf,
    ) -> Self {
        reap_orphan(&pid_file, &binary);
        Self {
            name,
            ready_timeout,
            binary,
            arguments: helper_launch::arguments,
            pid_file,
            running: None,
            failed: None,
            client: cleanup::client(),
            quitting: Arc::default(),
        }
    }

    /// The same helper started with `arguments` instead of `llama-server`'s: for a helper of
    /// our own that serves `/health` the same way, and on port 0 listens on a free one.
    #[must_use]
    pub fn with_arguments(mut self, arguments: fn(&HelperModel, u16) -> Vec<String>) -> Self {
        self.arguments = arguments;
        self
    }

    /// The flag that tells [`Self::ensure`] the app is quitting. It is set without this
    /// helper's lock, which a request waiting for the model to load holds.
    pub fn quit_flag(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.quitting)
    }

    /// The helper for `model`, without waiting: started when it is not running or runs another
    /// model, and polled on `/health` once while it loads. One that exits while loading or is
    /// not ready within its ready timeout, or a start that failed less than [`RETRY_AFTER`]
    /// ago, is an error. The caller polls again until its own deadline, without holding the
    /// helper's lock meanwhile.
    pub fn start_or_poll(&mut self, model: &HelperModel) -> Result<Start, HelperError> {
        if let Some((failed, at, why)) = &self.failed
            && failed == model
            && at.elapsed() < RETRY_AFTER
        {
            return Err(HelperError::RecentlyFailed(self.name, why.clone()));
        }
        self.poll(model).inspect_err(|error| {
            tracing::warn!(helper = self.name, %error, "helper did not start");
            self.failed = Some((model.clone(), Instant::now(), error.to_string()));
        })
    }

    /// The port of a helper serving `model`, blocking until it is ready. Starts it when it is
    /// not running or runs another model.
    pub fn ensure(&mut self, model: &HelperModel) -> Result<u16, HelperError> {
        loop {
            if let Start::Ready(port) = self.poll(model)? {
                return Ok(port);
            }
            if self.quitting.load(Ordering::SeqCst) {
                self.stop();
                return Err(HelperError::Exited(self.name));
            }
            std::thread::sleep(POLL);
        }
    }

    /// Takes the helper for `model` one step on: starts it when it is not running, runs another
    /// model or ended after it was ready, else asks it once whether it is ready. An error
    /// leaves none running.
    fn poll(&mut self, model: &HelperModel) -> Result<Start, HelperError> {
        let Some(running) = self.running.as_mut().filter(|r| r.model == *model) else {
            return self.spawn(model);
        };
        if !matches!(running.child.try_wait(), Ok(None)) {
            let was_ready = running.ready.is_some();
            self.stop();
            return if was_ready {
                self.spawn(model)
            } else {
                Err(HelperError::Exited(self.name))
            };
        }
        if running.ready.is_none() {
            running.ready = port::listening_ports(running.child.id())
                .into_iter()
                .find(|&port| healthy(&self.client, port));
            if let Some(port) = running.ready {
                tracing::info!(
                    helper = self.name,
                    model = %model.id,
                    port,
                    seconds = running.started.elapsed().as_secs_f64(),
                    "helper ready"
                );
            }
        }
        if let Some(port) = running.ready {
            running.last_used = Instant::now();
            return Ok(Start::Ready(port));
        }
        if running.started.elapsed() >= self.ready_timeout {
            self.stop();
            return Err(HelperError::NotReady(
                self.name,
                self.ready_timeout.as_secs(),
            ));
        }
        Ok(Start::Loading)
    }

    /// Marks the helper as used now, so a long request is not followed by an idle stop.
    pub fn touch(&mut self) {
        if let Some(running) = self.running.as_mut() {
            running.last_used = Instant::now();
        }
    }

    /// Stops the helper when it has not been used for `idle`.
    pub fn stop_if_idle(&mut self, idle: Duration) {
        if self
            .running
            .as_ref()
            .is_some_and(|r| r.last_used.elapsed() >= idle)
        {
            tracing::info!(helper = self.name, "helper idle, stopping");
            self.stop();
        }
    }

    /// Stops the helper, if one runs, and waits for it.
    pub fn stop(&mut self) {
        let Some(mut running) = self.running.take() else {
            return;
        };
        terminate(&mut running.child);
        let _ = fs::remove_file(&self.pid_file);
    }

    /// Starts the helper process for `model`, in place of any that runs, and writes its pid
    /// file; it is still loading when this returns.
    fn spawn(&mut self, model: &HelperModel) -> Result<Start, HelperError> {
        self.stop();
        if !self.binary.is_file() {
            return Err(HelperError::Missing(
                self.name,
                self.binary.display().to_string(),
            ));
        }
        for file in std::iter::once(&model.model_file).chain(&model.draft_file) {
            if !Path::new(file).is_file() {
                return Err(HelperError::ModelMissing(self.name, file.clone()));
            }
        }
        let mut command = Command::new(&self.binary);
        command
            .args((self.arguments)(model, ANY_PORT))
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        // `LLAMA_ARG_*` and `LLAMA_API_KEY` would reconfigure the helper behind its flags.
        for (key, _) in std::env::vars_os() {
            if key.to_string_lossy().starts_with("LLAMA_") {
                command.env_remove(key);
            }
        }
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            command.creation_flags(CREATE_NO_WINDOW);
        }
        #[cfg_attr(not(windows), allow(unused_mut))]
        let mut child = command
            .spawn()
            .map_err(|e| HelperError::Spawn(self.name, e.to_string()))?;
        #[cfg(windows)]
        let job = match crate::process_tree::Job::holding(&child) {
            Ok(job) => job,
            Err(error) => {
                terminate(&mut child);
                return Err(HelperError::Spawn(self.name, error.to_string()));
            }
        };
        if let Some(parent) = self.pid_file.parent() {
            let _ = fs::create_dir_all(parent);
        }
        let _ = fs::write(&self.pid_file, child.id().to_string());
        let started = Instant::now();
        self.running = Some(RunningHelper {
            child,
            model: model.clone(),
            last_used: started,
            started,
            ready: None,
            #[cfg(windows)]
            _job: job,
        });
        Ok(Start::Loading)
    }
}

impl Drop for Helper {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Whether the helper on `port` answers `/health` with 200 and `ok`.
fn healthy(client: &reqwest::blocking::Client, port: u16) -> bool {
    client
        .get(format!("http://127.0.0.1:{port}/health"))
        .timeout(POLL_TIMEOUT)
        .send()
        .ok()
        .filter(|r| r.status().is_success())
        .and_then(|r| r.text().ok())
        .is_some_and(|body| body.contains("ok"))
}

/// Asks the helper to stop (SIGTERM), then kills it (SIGKILL) if it has not within a second.
/// Windows has no polite signal: the process is ended at once.
fn terminate(child: &mut Child) {
    // Already reaped: its pid may belong to another process by now.
    if !matches!(child.try_wait(), Ok(None)) {
        return;
    }
    #[cfg(unix)]
    {
        if let Ok(pid) = i32::try_from(child.id()) {
            // SAFETY: sends a signal to our own child, whose pid it still holds unreaped (checked
            // just above).
            unsafe {
                libc::kill(pid, libc::SIGTERM);
            }
        }
        let deadline = Instant::now() + Duration::from_secs(1);
        while Instant::now() < deadline {
            if !matches!(child.try_wait(), Ok(None)) {
                return;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }
    let _ = child.kill();
    let _ = child.wait();
}

/// Stops the helper `pid_file` names when its [`Helper`] is locked (at quit, during a request),
/// with the same executable check as for an orphan, so only our own helper is touched.
pub fn stop_by_pid_file(pid_file: &Path, binary: &Path) {
    reap_orphan(pid_file, binary);
}

/// Stops the process `pid_file` names if its executable is `binary`: pids are reused, so only
/// our own helper is touched. On Windows the Job Object already ended it.
fn reap_orphan(pid_file: &Path, binary: &Path) {
    let Some(pid) = fs::read_to_string(pid_file)
        .ok()
        .and_then(|s| s.trim().parse::<i32>().ok())
    else {
        return;
    };
    let _ = fs::remove_file(pid_file);
    #[cfg(target_os = "macos")]
    if executable_of(pid).is_some_and(|path| same_file(&path, binary)) {
        tracing::info!(pid, "stopping a helper left by a crashed launch");
        // SAFETY: the pid's executable was just checked to be our helper.
        unsafe {
            libc::kill(pid, libc::SIGKILL);
        }
    }
    #[cfg(not(target_os = "macos"))]
    let _ = (pid, binary);
}

#[cfg(target_os = "macos")]
fn executable_of(pid: i32) -> Option<PathBuf> {
    let mut buffer = vec![0u8; libc::PROC_PIDPATHINFO_MAXSIZE as usize];
    // SAFETY: the buffer is PROC_PIDPATHINFO_MAXSIZE bytes, as proc_pidpath requires.
    let length = unsafe {
        libc::proc_pidpath(
            pid,
            buffer.as_mut_ptr().cast(),
            u32::try_from(buffer.len()).ok()?,
        )
    };
    let length = usize::try_from(length).ok().filter(|&n| n > 0)?;
    buffer.truncate(length);
    String::from_utf8(buffer).ok().map(PathBuf::from)
}

#[cfg(target_os = "macos")]
fn same_file(a: &Path, b: &Path) -> bool {
    match (fs::canonicalize(a), fs::canonicalize(b)) {
        (Ok(a), Ok(b)) => a == b,
        _ => false,
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    /// A folder with a model file, removed when dropped.
    struct Scratch(PathBuf);

    impl Scratch {
        fn new(name: &str) -> Self {
            let dir =
                std::env::temp_dir().join(format!("utter-helper-{name}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).unwrap();
            fs::write(dir.join("model.gguf"), "").unwrap();
            Self(dir)
        }

        fn model(&self) -> HelperModel {
            HelperModel {
                id: "file:model.gguf".into(),
                model_file: self.0.join("model.gguf").display().to_string(),
                draft_file: None,
                drafts_from_prompt: false,
                context_tokens: 4_096,
                swa_full: false,
                no_repeat_penalty: false,
            }
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    /// A failed start is not retried at once, so each dictation does not wait for it.
    #[test]
    fn a_failed_start_is_not_retried_at_once() {
        let scratch = Scratch::new("missing");
        let mut helper = Helper::new(scratch.0.join("no-such-helper"), scratch.0.join("pid"));
        let model = scratch.model();
        assert!(matches!(
            helper.start_or_poll(&model),
            Err(HelperError::Missing(..))
        ));
        assert!(matches!(
            helper.start_or_poll(&model),
            Err(HelperError::RecentlyFailed(..))
        ));
    }

    /// A helper still loading is left loading: polling returns at once, and one that is never
    /// ready fails after its ready timeout.
    #[cfg(unix)]
    #[test]
    fn a_loading_helper_does_not_hold_the_caller() {
        use std::os::unix::fs::PermissionsExt;
        let scratch = Scratch::new("loading");
        let binary = scratch.0.join("llama-server");
        fs::write(&binary, "#!/bin/sh\nsleep 30\n").unwrap();
        fs::set_permissions(&binary, fs::Permissions::from_mode(0o755)).unwrap();
        let mut helper = Helper::named(
            "test",
            Duration::from_millis(600),
            binary,
            scratch.0.join("pid"),
        );
        let model = scratch.model();
        let asked = Instant::now();
        assert_eq!(helper.start_or_poll(&model).unwrap(), Start::Loading);
        assert_eq!(helper.start_or_poll(&model).unwrap(), Start::Loading);
        assert!(asked.elapsed() < Duration::from_millis(600));
        std::thread::sleep(Duration::from_millis(700));
        assert!(matches!(
            helper.start_or_poll(&model),
            Err(HelperError::NotReady(..))
        ));
        assert!(helper.running.is_none());
        assert!(matches!(
            helper.start_or_poll(&model),
            Err(HelperError::RecentlyFailed(..))
        ));
    }

    /// A helper that exits while loading is an error at once, not started again.
    #[cfg(unix)]
    #[test]
    fn a_helper_that_exits_while_loading_is_an_error() {
        let scratch = Scratch::new("exits");
        let mut helper = Helper::new(PathBuf::from("/usr/bin/true"), scratch.0.join("pid"));
        assert!(matches!(
            helper.ensure(&scratch.model()),
            Err(HelperError::Exited(_))
        ));
        assert!(helper.running.is_none());
        assert!(!scratch.0.join("pid").exists());
    }

    /// The port is the one the helper's own process listens on, whichever it picked. The helper
    /// here is this test program, running [`stands_in_for_a_helper`].
    #[test]
    fn a_helper_is_found_on_the_port_it_picked() {
        let scratch = Scratch::new("port");
        let mut helper = Helper::new(std::env::current_exe().unwrap(), scratch.0.join("pid"))
            .with_arguments(|_, port| {
                assert_eq!(port, ANY_PORT);
                [
                    "helper::tests::stands_in_for_a_helper",
                    "--exact",
                    "--ignored",
                ]
                .map(str::to_owned)
                .to_vec()
            });
        let model = scratch.model();
        let port = helper.ensure(&model).unwrap();
        let pid = helper.running.as_ref().unwrap().child.id();
        assert_eq!(port::listening_ports(pid), [port]);
        assert_eq!(helper.start_or_poll(&model).unwrap(), Start::Ready(port));
        helper.stop();
        assert!(!healthy(&cleanup::client(), port));
    }

    /// Not a test: the helper process of [`a_helper_is_found_on_the_port_it_picked`]. Answers
    /// `/health` on a free port until it is stopped, or for 20 s.
    #[test]
    #[ignore = "run as a process by another test"]
    fn stands_in_for_a_helper() {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let mut stream = stream.unwrap();
                let _ = stream.read(&mut [0; 1_024]);
                let _ = stream.write_all(
                    b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok",
                );
            }
        });
        std::thread::sleep(Duration::from_secs(20));
    }
}
