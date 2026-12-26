//! The local socket between `utter` and the app, on interprocess's blocking local sockets: a
//! Unix domain socket in a folder only its owner can open on macOS, and a named pipe whose
//! security descriptor admits only its owner on Windows. One request line, progress lines for
//! a long job, then one reply line. Every line from the app carries the token from its
//! socket-token file, and `utter` trusts only lines that do, so another account that grabbed
//! the socket name first cannot feed it answers.

use crate::paths::Address;
use crate::protocol::{Command, ErrorKind, MAX_LINE, ProgressLine, Reply, Request, VERSION};
use interprocess::local_socket::prelude::*;
use interprocess::local_socket::{
    GenericFilePath, GenericNamespaced, Listener, ListenerOptions, Name, Stream,
};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

/// The longest reply line read: a long meeting's record and write-up can exceed [`MAX_LINE`],
/// which caps what the app reads, not what it answers.
const MAX_REPLY: u64 = 256 << 20;

/// How long either side waits for the other's line.
pub const TIMEOUT: Duration = Duration::from_secs(10);

/// The longest socket path macOS's `sockaddr_un` holds, including its NUL.
#[cfg(unix)]
const SUN_PATH_LEN: usize = 104;

/// The Windows pipe's DACL: protected (no inherited entries), with one entry giving the pipe's
/// owner full access (`OW`, the owner rights SID), so no other account can open it.
#[cfg(windows)]
const OWNER_ONLY_SDDL: &str = "D:P(A;;GA;;;OW)";

fn name(address: &Address) -> io::Result<Name<'_>> {
    match address {
        Address::Path(path) => path.as_path().to_fs_name::<GenericFilePath>(),
        Address::Pipe(pipe) => pipe.as_str().to_ns_name::<GenericNamespaced>(),
    }
}

/// The app's reply to a request, and an action to run once it is sent (`stop` quits then).
pub struct Answer {
    pub reply: Reply,
    pub then: Option<Box<dyn FnOnce() + Send>>,
}

impl std::fmt::Debug for Answer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Answer")
            .field("reply", &self.reply)
            .finish_non_exhaustive()
    }
}

impl From<Reply> for Answer {
    fn from(reply: Reply) -> Self {
        Self { reply, then: None }
    }
}

/// Where a long job's progress goes: a line on the requesting connection, or, for a request
/// made inside the app (the window's `ask` command), a callback.
pub struct Progress<'a> {
    sink: &'a mut dyn FnMut(serde_json::Value) -> io::Result<()>,
}

impl std::fmt::Debug for Progress<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Progress").finish_non_exhaustive()
    }
}

impl<'a> Progress<'a> {
    /// Progress handed to `sink`; an error from it means the requester went away.
    pub fn to(sink: &'a mut dyn FnMut(serde_json::Value) -> io::Result<()>) -> Self {
        Self { sink }
    }

    /// Sends one progress line; an error means `utter` went away (the job may stop).
    pub fn send(&mut self, progress: impl serde::Serialize) -> io::Result<()> {
        (self.sink)(serde_json::to_value(progress).map_err(io::Error::other)?)
    }
}

/// Writes one progress line carrying `token` to `stream`.
fn send_line(stream: &mut Stream, token: &str, progress: serde_json::Value) -> io::Result<()> {
    let line = ProgressLine {
        v: VERSION,
        progress,
        token: token.to_owned(),
    };
    let mut text = serde_json::to_string(&line).map_err(io::Error::other)?;
    text.push('\n');
    stream.write_all(text.as_bytes())?;
    stream.flush()
}

/// The file the app writes a fresh token to at each start, readable only by the user, so `utter`
/// can tell this user's Utter from a socket someone else made first (Windows pipe names are
/// shared by every account). The app writes it before it listens.
pub fn token_path(config_dir: &Path) -> std::path::PathBuf {
    config_dir.join("socket-token")
}

/// Writes a fresh random token to [`token_path`] and returns it.
pub fn write_token(config_dir: &Path) -> io::Result<String> {
    use std::hash::{BuildHasher, RandomState};
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or_default();
    // `RandomState` keys come from the OS's randomness (seeded once per thread, then varied
    // per instance), so the token cannot be guessed by another account.
    let token: String = (0..4_u128)
        .map(|i| {
            format!(
                "{:016x}",
                RandomState::new().hash_one(nanos.wrapping_add(i))
            )
        })
        .collect();
    std::fs::create_dir_all(config_dir)?;
    let path = token_path(config_dir);
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(&path)?;
    // `mode` applies only when the file is created: tighten one that already exists before the
    // new token goes in, so another account can never read it.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        file.set_permissions(std::fs::Permissions::from_mode(0o600))?;
    }
    file.write_all(token.as_bytes())?;
    file.sync_all()?;
    Ok(token)
}

/// The token in [`token_path`], if any.
pub fn read_token(config_dir: &Path) -> Option<String> {
    std::fs::read_to_string(token_path(config_dir))
        .ok()
        .map(|t| t.trim().to_owned())
        .filter(|t| !t.is_empty())
}

/// Starts listening at `address`, taking the place of a socket a crashed app left behind.
pub fn listen(address: &Address) -> io::Result<Listener> {
    #[cfg(unix)]
    if let Address::Path(path) = address {
        prepare_folder(path)?;
    }
    let options = ListenerOptions::new().name(name(address)?);
    #[cfg(unix)]
    let options = options.try_overwrite(true);
    #[cfg(windows)]
    let options = {
        use interprocess::os::windows::local_socket::ListenerOptionsExt;
        use interprocess::os::windows::security_descriptor::SecurityDescriptor;
        let sddl = widestring::U16CString::from_str(OWNER_ONLY_SDDL).map_err(io::Error::other)?;
        options.security_descriptor(SecurityDescriptor::deserialize(&sddl)?)
    };
    options.create_sync()
}

/// Checks the socket's folder: creates it if missing (except on macOS, whose per-user temp
/// folder always exists), refuses it unless only its owner can open it, and checks the path
/// fits `sun_path`.
#[cfg(unix)]
fn prepare_folder(path: &Path) -> io::Result<()> {
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
    if path.as_os_str().as_bytes().len() >= SUN_PATH_LEN {
        return Err(io::Error::other(format!(
            "the socket path {} is longer than a Unix socket allows",
            path.display()
        )));
    }
    let dir = path
        .parent()
        .ok_or_else(|| io::Error::other("the socket path has no folder"))?;
    if !cfg!(target_os = "macos") && !dir.exists() {
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(dir)?;
    }
    let mode = std::fs::metadata(dir)?.permissions().mode();
    if mode & 0o077 != 0 {
        return Err(io::Error::other(format!(
            "{} can be opened by other users (mode {:o}); the socket is not made there",
            dir.display(),
            mode & 0o777
        )));
    }
    Ok(())
}

/// Answers each connection on its own thread with `handle`, until the listener stops; every
/// line sent carries `token`, the one in [`token_path`].
pub fn serve(
    listener: Listener,
    token: String,
    handle: impl Fn(Command, &mut Progress<'_>) -> Answer + Send + Sync + 'static,
) {
    let handle = Arc::new(handle);
    let token: Arc<str> = token.into();
    for connection in listener.incoming() {
        let stream = match connection {
            Ok(stream) => stream,
            Err(error) => {
                tracing::warn!(%error, "a connection to the socket failed");
                continue;
            }
        };
        let handle = Arc::clone(&handle);
        let token = Arc::clone(&token);
        let spawned = std::thread::Builder::new()
            .name("utter-socket".into())
            .spawn(move || {
                if let Err(error) = answer(stream, &token, handle.as_ref()) {
                    tracing::warn!(%error, "a socket request was not answered");
                }
            });
        if let Err(error) = spawned {
            tracing::warn!(%error, "no thread for a socket request");
        }
    }
}

/// Sets how long `stream` waits for a line each way. interprocess has no timeouts for Windows
/// named pipes (`Unsupported`), so there the wait is unbounded; the other side exiting still
/// ends it. `utter` does not rely on this for replies: [`call_with`] times them itself.
fn set_timeouts(stream: &Stream, recv: Option<Duration>, send: Option<Duration>) -> io::Result<()> {
    match stream
        .set_recv_timeout(recv)
        .and_then(|()| stream.set_send_timeout(send))
    {
        Err(error) if cfg!(windows) && error.kind() == io::ErrorKind::Unsupported => Ok(()),
        set => set,
    }
}

/// Reads one request line from `stream`, answers it with one reply line carrying `token`, then
/// runs the answer's follow-up action.
fn answer(
    stream: Stream,
    token: &str,
    handle: &(impl Fn(Command, &mut Progress<'_>) -> Answer + ?Sized),
) -> io::Result<()> {
    set_timeouts(&stream, Some(TIMEOUT), Some(TIMEOUT))?;
    let mut connection = BufReader::new(stream);
    let mut line = String::new();
    (&mut connection).take(MAX_LINE).read_line(&mut line)?;
    let mut answer = match request(&line) {
        Ok(command) => {
            let stream = connection.get_mut();
            let mut sink = |progress| send_line(stream, token, progress);
            handle(command, &mut Progress::to(&mut sink))
        }
        Err(reply) => reply.into(),
    };
    token.clone_into(&mut answer.reply.token);
    let mut text = serde_json::to_string(&answer.reply).map_err(io::Error::other)?;
    text.push('\n');
    let stream = connection.get_mut();
    stream.write_all(text.as_bytes())?;
    stream.flush()?;
    if let Some(then) = answer.then {
        then();
    }
    Ok(())
}

/// Parses a request line into its command, or the reply refusing it.
fn request(line: &str) -> Result<Command, Reply> {
    let value: serde_json::Value = serde_json::from_str(line.trim()).map_err(|error| {
        Reply::failed(
            ErrorKind::BadRequest,
            format!("the request did not read: {error}"),
        )
    })?;
    let version = value.get("v").and_then(serde_json::Value::as_u64);
    if version != Some(u64::from(VERSION)) {
        return Err(Reply::failed(
            ErrorKind::Version,
            format!(
                "Utter speaks protocol {VERSION}; this utter sent {}",
                version.map_or_else(|| "none".to_owned(), |v| v.to_string())
            ),
        ));
    }
    serde_json::from_value::<Request>(value)
        .map(|request| request.command)
        .map_err(|error| Reply::failed(ErrorKind::BadRequest, format!("not a request: {error}")))
}

/// Why `utter` got no reply.
#[derive(Debug)]
pub enum CallError {
    /// Nothing listens at the address: the app is not running.
    NotRunning,
    Io(io::Error),
    /// The app's reply could not be parsed.
    BadReply(String),
    /// The answer lacked the token in this file: it is not this account's Utter.
    NotOurs(std::path::PathBuf),
}

impl std::fmt::Display for CallError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            CallError::NotRunning => f.write_str("Utter is not running"),
            CallError::Io(error) => write!(f, "the socket failed: {error}"),
            CallError::BadReply(why) => write!(f, "Utter's reply did not read: {why}"),
            CallError::NotOurs(file) => write!(
                f,
                "what answers on Utter's socket is not this account's Utter (its token does \
                 not match {}); nothing it said is used",
                file.display()
            ),
        }
    }
}

impl std::error::Error for CallError {}

impl From<io::Error> for CallError {
    fn from(error: io::Error) -> Self {
        CallError::Io(error)
    }
}

/// Sends `command` to the app at `address`, whose config folder is `config_dir`, and waits for
/// its reply.
pub fn call(address: &Address, config_dir: &Path, command: Command) -> Result<Reply, CallError> {
    call_with(address, config_dir, command, Some(TIMEOUT), &mut |_| {})
}

/// Sends `command` and waits for its reply, up to `timeout` between lines (`None`: no limit),
/// passing each progress line to `on_progress`. A line without the token in `config_dir`'s
/// [`token_path`] ends the call with [`CallError::NotOurs`], except a version refusal with no
/// data, which only advises a restart (an older app has no token to give).
pub fn call_with(
    address: &Address,
    config_dir: &Path,
    command: Command,
    timeout: Option<Duration>,
    on_progress: &mut dyn FnMut(serde_json::Value),
) -> Result<Reply, CallError> {
    let stream = match Stream::connect(name(address)?) {
        Ok(stream) => stream,
        Err(error)
            if matches!(
                error.kind(),
                io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
            ) =>
        {
            return Err(CallError::NotRunning);
        }
        Err(error) => return Err(error.into()),
    };
    set_timeouts(&stream, None, Some(TIMEOUT))?;
    let mut connection = BufReader::new(stream);
    let mut text = serde_json::to_string(&Request::new(command))
        .map_err(|e| CallError::BadReply(e.to_string()))?;
    text.push('\n');
    // The app reads no more than this; a longer request would arrive truncated.
    if text.len() as u64 > MAX_LINE {
        return Err(CallError::Io(io::Error::other(format!(
            "the request is {} KiB, more than the {} KiB Utter reads",
            text.len() / 1024,
            MAX_LINE / 1024
        ))));
    }
    connection.get_mut().write_all(text.as_bytes())?;
    connection.get_mut().flush()?;
    // Read after connecting: the app writes the file before it listens.
    let expected = read_token(config_dir);
    let lines = reply_lines(connection)?;
    loop {
        let line = next_line(&lines, timeout)?;
        if line.trim().is_empty() {
            return Err(CallError::BadReply(
                "the connection closed with no reply".into(),
            ));
        }
        let value: serde_json::Value =
            serde_json::from_str(line.trim()).map_err(|e| CallError::BadReply(e.to_string()))?;
        let ours = expected
            .as_deref()
            .is_some_and(|token| value.get("token").and_then(|t| t.as_str()) == Some(token));
        if let Ok(progress) = serde_json::from_value::<ProgressLine>(value.clone()) {
            if !ours {
                return Err(CallError::NotOurs(token_path(config_dir)));
            }
            on_progress(progress.progress);
            continue;
        }
        let reply: Reply =
            serde_json::from_value(value).map_err(|e| CallError::BadReply(e.to_string()))?;
        if !ours && !(reply.kind == Some(ErrorKind::Version) && reply.data.is_none()) {
            return Err(CallError::NotOurs(token_path(config_dir)));
        }
        return Ok(reply);
    }
}

/// The lines `connection` brings, read on a thread of their own so [`next_line`] can stop
/// waiting: interprocess has no read timeouts on Windows named pipes. The thread ends with the
/// connection, or at the first line after nobody takes them.
fn reply_lines(
    mut connection: BufReader<Stream>,
) -> io::Result<std::sync::mpsc::Receiver<io::Result<String>>> {
    let (send, lines) = std::sync::mpsc::channel();
    std::thread::Builder::new()
        .name("utter-socket-reply".into())
        .spawn(move || {
            loop {
                let mut line = String::new();
                let read = (&mut connection).take(MAX_REPLY).read_line(&mut line);
                let last = !matches!(read, Ok(n) if n > 0);
                if send.send(read.map(|_| line)).is_err() || last {
                    return;
                }
            }
        })?;
    Ok(lines)
}

/// The next line from [`reply_lines`], waiting at most `timeout` (`None`: no limit); an empty
/// line when the connection closed.
fn next_line(
    lines: &std::sync::mpsc::Receiver<io::Result<String>>,
    timeout: Option<Duration>,
) -> io::Result<String> {
    use std::sync::mpsc::RecvTimeoutError;
    let got = match timeout {
        Some(timeout) => lines.recv_timeout(timeout),
        None => lines.recv().map_err(|_| RecvTimeoutError::Disconnected),
    };
    match got {
        Ok(read) => read,
        Err(RecvTimeoutError::Timeout) => Err(io::Error::new(
            io::ErrorKind::TimedOut,
            "Utter did not answer in time",
        )),
        Err(RecvTimeoutError::Disconnected) => Ok(String::new()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_request_at_another_version_is_refused_with_ours() {
        let reply = request(r#"{"v":99,"cmd":"status"}"#).expect_err("refused");
        assert_eq!(reply.kind, Some(ErrorKind::Version));
        assert!(reply.error.unwrap_or_default().contains("protocol 39"));
        let reply = request(r#"{"v":39,"cmd":"dance"}"#).expect_err("refused");
        assert_eq!(reply.kind, Some(ErrorKind::BadRequest));
        assert_eq!(
            request(r#"{"v":39,"cmd":"stop"}"#).ok(),
            Some(Command::Stop)
        );
    }

    #[cfg(unix)]
    #[test]
    fn utter_and_the_app_talk_over_the_socket() {
        use crate::protocol::Status;
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("utter-common-socket-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let address = Address::Path(dir.join("s.sock"));
        let config_dir = dir.join("config");
        assert!(matches!(
            call(&address, &config_dir, Command::Status),
            Err(CallError::NotRunning)
        ));

        // The Mac's socket folder is the user's temp folder, which always exists; elsewhere
        // `listen` makes it.
        if cfg!(target_os = "macos") {
            use std::os::unix::fs::DirBuilderExt;
            std::fs::DirBuilder::new()
                .mode(0o700)
                .create(&dir)
                .expect("folder");
        }
        let listener = listen(&address).expect("listens");
        let token = write_token(&config_dir).expect("token");
        let mode = std::fs::metadata(&dir)
            .expect("folder")
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o700);
        let (stopped_tx, stopped_rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            serve(listener, token, move |command, progress| match command {
                Command::ModelsPull { .. } => {
                    for done in [1.0, 2.0] {
                        progress
                            .send(crate::protocol::PullProgress {
                                done_mb: done,
                                total_mb: 2.0,
                            })
                            .expect("sent");
                    }
                    Reply::done("pulled").into()
                }
                Command::Status => Reply::done(Status {
                    version: "0.0.1".into(),
                    pid: 1,
                    settings_file: "settings.toml".into(),
                    log_file: None,
                    model: None,
                    model_installed: false,
                    language: "auto".into(),
                    microphone: None,
                    microphone_shown: None,
                    cleanup: "off".into(),
                    listening: true,
                    problems: Vec::new(),
                })
                .into(),
                Command::Stop => {
                    let stopped_tx = stopped_tx.clone();
                    Answer {
                        reply: Reply::done(()),
                        then: Some(Box::new(move || {
                            let _ = stopped_tx.send(());
                        })),
                    }
                }
                Command::MeetingStatus => {
                    std::thread::sleep(Duration::from_millis(500));
                    Reply::done(()).into()
                }
                _ => Reply::failed(ErrorKind::Failed, "not here").into(),
            });
        });

        let reply = call(&address, &config_dir, Command::Status).expect("answers");
        assert!(reply.ok);
        // A reply slower than the wait ends the call as timed out, as on Windows pipes too.
        let slow = call_with(
            &address,
            &config_dir,
            Command::MeetingStatus,
            Some(Duration::from_millis(50)),
            &mut |_| {},
        );
        assert!(
            matches!(&slow, Err(CallError::Io(e)) if e.kind() == io::ErrorKind::TimedOut),
            "{slow:?}"
        );
        let status: Status = serde_json::from_value(reply.data.expect("data")).expect("status");
        assert_eq!(status.language, "auto");
        let reply = call(
            &address,
            &config_dir,
            Command::ConfigSet {
                key: "language".into(),
                value: "en".into(),
            },
        )
        .expect("answers");
        assert_eq!(reply.error.as_deref(), Some("not here"));
        let mut seen = Vec::new();
        let reply = call_with(
            &address,
            &config_dir,
            Command::ModelsPull {
                id: "m".into(),
                onboarding: false,
            },
            None,
            &mut |line| seen.push(line["done_mb"].as_f64().unwrap_or_default()),
        )
        .expect("answers");
        assert_eq!(seen, vec![1.0, 2.0]);
        assert_eq!(reply.data, Some(serde_json::json!("pulled")));
        assert!(
            call(&address, &config_dir, Command::Stop)
                .expect("answers")
                .ok
        );
        stopped_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("ran after the reply");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Answers every connection at `address` with `line`, as an app this test does not trust.
    #[cfg(unix)]
    fn answer_with(address: &Address, line: &'static str) {
        let listener = listen(address).expect("listens");
        std::thread::spawn(move || {
            for mut stream in listener.incoming().flatten() {
                let mut request = String::new();
                let _ = BufReader::new(&mut stream).read_line(&mut request);
                let _ = stream.write_all(line.as_bytes());
            }
        });
    }

    #[cfg(unix)]
    #[test]
    fn only_lines_with_this_accounts_token_are_believed() {
        use std::os::unix::fs::DirBuilderExt;
        let dir = std::env::temp_dir().join(format!("utter-common-ours-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::DirBuilder::new()
            .mode(0o700)
            .create(&dir)
            .expect("folder");
        let config_dir = dir.join("config");
        std::fs::create_dir_all(&config_dir).expect("config");
        std::fs::write(token_path(&config_dir), "mine").expect("token");
        let cases = [
            (r#"{"v":5,"ok":true,"data":1,"token":"theirs"}"#, false),
            (r#"{"v":5,"ok":true,"data":1}"#, false),
            (r#"{"v":5,"progress":1,"token":"theirs"}"#, false),
            (r#"{"v":5,"ok":true,"data":1,"token":"mine"}"#, true),
            // An older app's refusal of the version, with no token: believed, as it says only
            // to restart.
            (
                r#"{"v":3,"ok":false,"kind":"version","error":"Utter speaks protocol 3"}"#,
                true,
            ),
            (
                r#"{"v":3,"ok":false,"kind":"version","data":1,"error":"protocol 3"}"#,
                false,
            ),
        ];
        for (i, (line, believed)) in cases.into_iter().enumerate() {
            let address = Address::Path(dir.join(format!("{i}.sock")));
            answer_with(&address, line);
            let result = call(&address, &config_dir, Command::Status);
            assert_eq!(
                !matches!(result, Err(CallError::NotOurs(_))),
                believed,
                "{line}: {result:?}"
            );
        }

        // No token file: nothing is believed.
        std::fs::remove_file(token_path(&config_dir)).expect("removed");
        let address = Address::Path(dir.join("none.sock"));
        answer_with(&address, r#"{"v":5,"ok":true,"token":""}"#);
        assert!(matches!(
            call(&address, &config_dir, Command::Status),
            Err(CallError::NotOurs(_))
        ));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_token_is_fresh_and_readable_back() {
        let dir = std::env::temp_dir().join(format!("utter-common-token-{}", std::process::id()));
        let first = write_token(&dir).expect("written");
        assert_eq!(first.len(), 64);
        assert_eq!(read_token(&dir).as_deref(), Some(first.as_str()));
        assert_ne!(write_token(&dir).expect("written"), first);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(token_path(&dir))
                .expect("file")
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn a_token_file_others_could_read_is_made_private() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("utter-common-loose-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("folder");
        std::fs::write(token_path(&dir), "old").expect("token");
        std::fs::set_permissions(token_path(&dir), std::fs::Permissions::from_mode(0o644))
            .expect("mode");
        write_token(&dir).expect("written");
        let mode = std::fs::metadata(token_path(&dir))
            .expect("file")
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn a_folder_others_can_open_is_refused() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("utter-common-open-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("folder");
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).expect("mode");
        let refused = listen(&Address::Path(dir.join("s.sock")));
        assert!(refused.is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
