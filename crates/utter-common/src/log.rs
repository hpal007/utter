//! The app's log file: written by Utter, read by `utter debug log`, `utter status` and
//! `utter doctor`. Keeps the current file and the previous one, each at most [`MAX_BYTES`] unless
//! the current one cannot be set aside: then it grows until it can.

use std::fs::{File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

/// The log file's name in the app's log folder.
pub const FILE_NAME: &str = "utter.log";

/// The previous log file, kept once the current one reaches [`MAX_BYTES`].
pub const OLD_FILE_NAME: &str = "utter.log.1";

/// Size at which the log file becomes [`OLD_FILE_NAME`] and a new one starts.
pub const MAX_BYTES: u64 = 2 * 1024 * 1024;

/// The log file in `dir`.
pub fn file_in(dir: &Path) -> PathBuf {
    dir.join(FILE_NAME)
}

/// A log file that rotates once it holds `max` bytes, keeping the previous file.
#[derive(Debug)]
pub struct RotatingFile {
    path: PathBuf,
    file: File,
    written: u64,
    max: u64,
    /// The size past which the file is set aside: `max`, or more after that failed.
    rotate_past: u64,
}

impl RotatingFile {
    /// Opens [`FILE_NAME`] in `dir` for appending, creating the folder and file if needed.
    /// The file is readable by this user only.
    pub fn open(dir: &Path) -> io::Result<Self> {
        Self::open_with(dir, MAX_BYTES)
    }

    /// [`RotatingFile::open`] with a custom size cap.
    pub fn open_with(dir: &Path, max: u64) -> io::Result<Self> {
        std::fs::create_dir_all(dir)?;
        let path = file_in(dir);
        let file = append(&path)?;
        let written = file.metadata()?.len();
        let mut opened = Self {
            path,
            file,
            written,
            max,
            rotate_past: max,
        };
        if opened.written >= max {
            opened.rotate_or_grow()?;
        }
        Ok(opened)
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Renames the file to [`OLD_FILE_NAME`], replacing any file there, and starts a new one.
    fn rotate(&mut self) -> io::Result<()> {
        self.file.flush()?;
        std::fs::rename(&self.path, self.path.with_file_name(OLD_FILE_NAME))?;
        self.file = append(&self.path)?;
        self.written = 0;
        self.rotate_past = self.max;
        Ok(())
    }

    /// Rotates, or keeps writing to the file as it is when that fails (on Windows another
    /// program can hold it open). The log says so, and the next try is an eighth of `max` on.
    fn rotate_or_grow(&mut self) -> io::Result<()> {
        if let Err(error) = self.rotate() {
            self.rotate_past = self.written + self.max / 8;
            let line = format!("WARN the log file was not set aside, so it grows: {error}\n");
            self.file.write_all(line.as_bytes())?;
            self.written += line.len() as u64;
        }
        Ok(())
    }
}

impl Write for RotatingFile {
    /// tracing-subscriber writes each event in one call, so a line is never split between
    /// the two files.
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if self.written > 0 && self.written + buf.len() as u64 > self.rotate_past {
            self.rotate_or_grow()?;
        }
        let n = self.file.write(buf)?;
        self.written += n as u64;
        Ok(n)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.file.flush()
    }
}

/// Opens `path` for appending, creating it with mode 0600 on Unix.
fn append(path: &Path) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.create(true).append(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options.open(path)
}

/// The last `count` lines of the log in `dir`, oldest first, reading into [`OLD_FILE_NAME`]
/// when the current file holds fewer.
pub fn tail(dir: &Path, count: usize) -> io::Result<Vec<String>> {
    let current = std::fs::read(file_in(dir))?;
    let mut lines = lines_of(&current);
    if lines.len() < count
        && let Ok(old) = std::fs::read(dir.join(OLD_FILE_NAME))
    {
        let mut older = lines_of(&old);
        older.append(&mut lines);
        lines = older;
    }
    let skip = lines.len().saturating_sub(count);
    Ok(lines.split_off(skip))
}

fn lines_of(bytes: &[u8]) -> Vec<String> {
    String::from_utf8_lossy(bytes)
        .lines()
        .map(str::to_owned)
        .collect()
}

/// Reads lines appended to a log file (like `tail -f`), starting again at the top when the
/// file is replaced by a rotation or truncated.
#[derive(Debug)]
pub struct Follow {
    path: PathBuf,
    offset: u64,
    /// Identity of the file being read, so a new file at the same path is read from its top.
    identity: Option<u64>,
    /// Bytes of a line not yet ended by a newline.
    partial: Vec<u8>,
}

impl Follow {
    /// Follows `path` from its current end.
    pub fn from_end(path: &Path) -> Self {
        let file = File::open(path).ok();
        Self {
            path: path.to_owned(),
            offset: file
                .as_ref()
                .and_then(|file| file.metadata().ok())
                .map_or(0, |meta| meta.len()),
            identity: file.as_ref().and_then(identity),
            partial: Vec::new(),
        }
    }

    /// The complete lines added since the last call. After a rotation, lines the old file
    /// gained after the last read are read from [`OLD_FILE_NAME`] first.
    pub fn new_lines(&mut self) -> io::Result<Vec<String>> {
        let mut file = match File::open(&self.path) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(error),
        };
        let meta = file.metadata()?;
        let len = meta.len();
        let now = identity(&file);
        if now != self.identity {
            let rest = self.rest_of_old();
            self.partial.extend_from_slice(&rest);
            self.offset = 0;
            self.identity = now;
        } else if len < self.offset {
            // Truncated in place: read again from the top.
            self.offset = 0;
            self.partial.clear();
        }
        if len > self.offset {
            file.seek(SeekFrom::Start(self.offset))?;
            let mut added = Vec::new();
            file.take(len - self.offset).read_to_end(&mut added)?;
            self.offset += added.len() as u64;
            self.partial.extend_from_slice(&added);
        }
        // Keep bytes, not text, until a line ends: a character can be split across two reads.
        let Some(end) = self.partial.iter().rposition(|&b| b == b'\n') else {
            return Ok(Vec::new());
        };
        let rest = self.partial.split_off(end + 1);
        let whole = std::mem::replace(&mut self.partial, rest);
        Ok(lines_of(&whole))
    }

    /// What the previously read file gained after `offset`, now that it is [`OLD_FILE_NAME`].
    /// Empty when the file there is a different one.
    fn rest_of_old(&self) -> Vec<u8> {
        if self.identity.is_none() || self.path.file_name() != Some(FILE_NAME.as_ref()) {
            return Vec::new();
        }
        let Ok(mut old) = File::open(self.path.with_file_name(OLD_FILE_NAME)) else {
            return Vec::new();
        };
        let mut rest = Vec::new();
        let same = identity(&old) == self.identity
            && old.metadata().is_ok_and(|meta| meta.len() >= self.offset);
        if same && old.seek(SeekFrom::Start(self.offset)).is_ok() {
            let _ = old.read_to_end(&mut rest);
        }
        rest
    }
}

/// Identifies `file` (inode on Unix, file index on Windows) so a rotation can be told apart
/// from a file that grew.
fn identity(file: &File) -> Option<u64> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        file.metadata().ok().map(|meta| meta.ino())
    }
    #[cfg(windows)]
    {
        use std::os::windows::io::AsRawHandle;
        use windows::Win32::Foundation::HANDLE;
        use windows::Win32::Storage::FileSystem::{
            BY_HANDLE_FILE_INFORMATION, GetFileInformationByHandle,
        };
        let mut info = BY_HANDLE_FILE_INFORMATION::default();
        // SAFETY: the handle is `file`'s, open for the whole call; `info` is a valid out-pointer.
        unsafe { GetFileInformationByHandle(HANDLE(file.as_raw_handle()), &raw mut info) }.ok()?;
        Some((u64::from(info.nFileIndexHigh) << 32) | u64::from(info.nFileIndexLow))
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = file;
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Temporary(PathBuf);

    impl Temporary {
        fn new(name: &str) -> Self {
            let dir = std::env::temp_dir()
                .join(format!("utter-common-log-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            Self(dir)
        }
    }

    impl Drop for Temporary {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn the_file_starts_again_past_its_cap_keeping_the_one_before() {
        let t = Temporary::new("rotate");
        let mut log = RotatingFile::open_with(&t.0, 30).expect("open");
        for n in 0..5 {
            log.write_all(format!("line {n} of the log\n").as_bytes())
                .expect("write");
        }
        let current = std::fs::read_to_string(file_in(&t.0)).expect("current");
        let old = std::fs::read_to_string(t.0.join(OLD_FILE_NAME)).expect("old");
        assert_eq!(current, "line 4 of the log\n");
        assert_eq!(old, "line 3 of the log\n");
        assert_eq!(
            tail(&t.0, 3).expect("tail"),
            ["line 3 of the log", "line 4 of the log"]
        );
        assert_eq!(tail(&t.0, 1).expect("tail"), ["line 4 of the log"]);
    }

    #[test]
    fn a_file_that_cannot_be_set_aside_keeps_its_lines_until_it_can() {
        let t = Temporary::new("held");
        let mut log = RotatingFile::open_with(&t.0, 80).expect("open");
        // A folder with something in it, where the old file goes, refuses the rename.
        let in_the_way = t.0.join(OLD_FILE_NAME);
        std::fs::create_dir_all(in_the_way.join("held")).expect("in the way");
        let line = format!("{}\n", "x".repeat(59));
        log.write_all(line.as_bytes()).expect("write");
        log.write_all(b"after the refusal\n").expect("write");
        log.write_all(line.as_bytes()).expect("write");
        let text = std::fs::read_to_string(file_in(&t.0)).expect("current");
        assert!(text.contains("after the refusal"), "{text}");
        assert!(text.contains("was not set aside"), "{text}");
        assert_eq!(text.matches(&line).count(), 2, "{text}");
        std::fs::remove_dir_all(&in_the_way).expect("out of the way");
        log.write_all(line.as_bytes()).expect("write");
        assert_eq!(
            std::fs::read_to_string(file_in(&t.0)).expect("current"),
            line
        );
        assert!(in_the_way.is_file());
    }

    #[test]
    fn a_full_file_is_set_aside_when_opened() {
        let t = Temporary::new("reopen");
        std::fs::create_dir_all(&t.0).expect("dir");
        std::fs::write(file_in(&t.0), "x".repeat(40)).expect("full");
        let log = RotatingFile::open_with(&t.0, 30).expect("open");
        assert_eq!(std::fs::metadata(log.path()).expect("meta").len(), 0);
        assert!(t.0.join(OLD_FILE_NAME).is_file());
    }

    #[cfg(unix)]
    #[test]
    fn the_file_is_this_users_alone() {
        use std::os::unix::fs::PermissionsExt;
        let t = Temporary::new("mode");
        let log = RotatingFile::open(&t.0).expect("open");
        let mode = std::fs::metadata(log.path())
            .expect("meta")
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
    }

    #[cfg(unix)]
    #[test]
    fn lines_written_just_before_a_rotation_are_not_missed() {
        let t = Temporary::new("follow-rotation");
        let mut log = RotatingFile::open_with(&t.0, 40).expect("open");
        let mut follow = Follow::from_end(log.path());
        log.write_all(b"said just before\n").expect("write");
        // "\u{2026}" is three bytes; the line is still whole when read.
        log.write_all("a line that starts the file again\u{2026}\n".as_bytes())
            .expect("write");
        assert_eq!(
            follow.new_lines().expect("read"),
            [
                "said just before",
                "a line that starts the file again\u{2026}"
            ]
        );
    }

    #[test]
    fn following_gives_whole_lines_and_survives_a_rotation() {
        let t = Temporary::new("follow");
        let mut log = RotatingFile::open_with(&t.0, 40).expect("open");
        log.write_all(b"before\n").expect("write");
        let mut follow = Follow::from_end(log.path());
        assert!(follow.new_lines().expect("read").is_empty());
        log.write_all(b"one\ntw").expect("write");
        assert_eq!(follow.new_lines().expect("read"), ["one"]);
        log.write_all(b"o\n").expect("write");
        assert_eq!(follow.new_lines().expect("read"), ["two"]);
        log.write_all(b"a line long enough to start the file again\n")
            .expect("write");
        assert_eq!(
            follow.new_lines().expect("read"),
            ["a line long enough to start the file again"]
        );
    }
}
