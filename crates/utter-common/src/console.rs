//! Terminal helpers for `utter`: turning echo off while a secret is typed, exiting quietly
//! when stdout's pipe closes, and the terminal's width.

/// Turns terminal echo off until dropped (termios on Unix, the console input mode on
/// Windows). On Unix a Ctrl-C while echo is off restores it before exiting, which Drop
/// alone would not.
#[derive(Debug)]
pub struct EchoOff {
    #[cfg(windows)]
    handle: windows::Win32::Foundation::HANDLE,
    #[cfg(windows)]
    mode: windows::Win32::System::Console::CONSOLE_MODE,
}

/// Terminal settings saved before echo went off, restored by Drop and the Ctrl-C handler.
#[cfg(unix)]
static SAVED_TERMIOS: std::sync::OnceLock<libc::termios> = std::sync::OnceLock::new();

#[cfg(unix)]
impl EchoOff {
    /// `None` when stdin is not a terminal.
    pub fn new() -> Option<Self> {
        // SAFETY: an all-zero termios is a valid value to be overwritten by tcgetattr.
        let mut current: libc::termios = unsafe { std::mem::zeroed() };
        // SAFETY: fd 0 is this process's stdin; `current` is a valid place to write.
        if unsafe { libc::tcgetattr(libc::STDIN_FILENO, &mut current) } != 0 {
            return None;
        }
        let saved = *SAVED_TERMIOS.get_or_init(|| current);
        let mut quiet = saved;
        quiet.c_lflag &= !libc::ECHO;
        // SAFETY: installs a handler that only calls the async-signal-safe tcsetattr and _exit.
        unsafe {
            libc::signal(
                libc::SIGINT,
                restore_and_exit as extern "C" fn(libc::c_int) as libc::sighandler_t,
            );
        }
        // SAFETY: fd 0 is stdin; `quiet` is the terminal's own settings with echo cleared.
        if unsafe { libc::tcsetattr(libc::STDIN_FILENO, libc::TCSANOW, &quiet) } != 0 {
            // SAFETY: puts back the default action for SIGINT.
            unsafe { libc::signal(libc::SIGINT, libc::SIG_DFL) };
            return None;
        }
        Some(Self {})
    }
}

#[cfg(unix)]
impl Drop for EchoOff {
    fn drop(&mut self) {
        if let Some(saved) = SAVED_TERMIOS.get() {
            // SAFETY: fd 0 is stdin; `saved` is what tcgetattr read from it.
            unsafe { libc::tcsetattr(libc::STDIN_FILENO, libc::TCSANOW, saved) };
        }
        // SAFETY: puts back the default action for SIGINT.
        unsafe { libc::signal(libc::SIGINT, libc::SIG_DFL) };
    }
}

/// SIGINT handler while echo is off: restores echo, then exits with SIGINT's usual status 130.
#[cfg(unix)]
extern "C" fn restore_and_exit(_: libc::c_int) {
    if let Some(saved) = SAVED_TERMIOS.get() {
        // SAFETY: tcsetattr is async-signal-safe; `saved` was set before this handler was.
        unsafe { libc::tcsetattr(libc::STDIN_FILENO, libc::TCSANOW, saved) };
    }
    // SAFETY: _exit is async-signal-safe and ends the process at once.
    unsafe { libc::_exit(130) }
}

/// Makes a closed stdout pipe end `utter` quietly, like `ls` (`utter history list | head`),
/// instead of panicking at the next print, since Rust ignores SIGPIPE by default. Sockets are
/// unaffected: std opens them so they never raise SIGPIPE.
#[cfg(unix)]
pub fn end_quietly_on_closed_pipe() {
    // SAFETY: puts back the default action for SIGPIPE, at startup before any thread runs.
    unsafe { libc::signal(libc::SIGPIPE, libc::SIG_DFL) };
}

/// No-op here: a closed pipe is an error on this OS, not a signal.
#[cfg(not(unix))]
pub fn end_quietly_on_closed_pipe() {}

/// The width in columns of the terminal stdout writes to; `None` when it is not one or does not
/// say.
#[cfg(unix)]
pub fn columns() -> Option<usize> {
    // SAFETY: an all-zero winsize is a valid value for TIOCGWINSZ to fill.
    let mut size: libc::winsize = unsafe { std::mem::zeroed() };
    // SAFETY: fd 1 is this process's stdout; TIOCGWINSZ writes only into `size`, and fails
    // without touching it when stdout is not a terminal.
    let done = unsafe { libc::ioctl(libc::STDOUT_FILENO, libc::TIOCGWINSZ, &mut size) };
    (done == 0 && size.ws_col > 0).then_some(usize::from(size.ws_col))
}

/// The width in columns of the console stdout writes to; `None` when it is not one.
#[cfg(windows)]
pub fn columns() -> Option<usize> {
    use windows::Win32::System::Console::{
        CONSOLE_SCREEN_BUFFER_INFO, GetConsoleScreenBufferInfo, GetStdHandle, STD_OUTPUT_HANDLE,
    };
    // SAFETY: GetStdHandle and GetConsoleScreenBufferInfo only read the process's own handle
    // and write into `info`.
    unsafe {
        let handle = GetStdHandle(STD_OUTPUT_HANDLE).ok()?;
        let mut info = CONSOLE_SCREEN_BUFFER_INFO::default();
        GetConsoleScreenBufferInfo(handle, &mut info).ok()?;
        let width = i32::from(info.srWindow.Right) - i32::from(info.srWindow.Left) + 1;
        usize::try_from(width).ok().filter(|&width| width > 0)
    }
}

/// The terminal's width in columns: not known on this OS.
#[cfg(not(any(unix, windows)))]
pub fn columns() -> Option<usize> {
    None
}

#[cfg(windows)]
impl EchoOff {
    /// `None` when stdin is not a console (a pipe, or a terminal such as mintty that is not one).
    pub fn new() -> Option<Self> {
        use windows::Win32::System::Console::{
            CONSOLE_MODE, ENABLE_ECHO_INPUT, GetConsoleMode, GetStdHandle, STD_INPUT_HANDLE,
            SetConsoleMode,
        };
        // SAFETY: GetStdHandle takes a constant and returns this process's own input handle, which
        // is not closed by its caller.
        let handle = unsafe { GetStdHandle(STD_INPUT_HANDLE) }.ok()?;
        let mut mode = CONSOLE_MODE::default();
        // SAFETY: `handle` is the input handle from above; `mode` is a valid place to write.
        unsafe { GetConsoleMode(handle, &mut mode) }.ok()?;
        // SAFETY: as above; only the echo flag changes, and Drop puts the mode back.
        unsafe { SetConsoleMode(handle, mode & !ENABLE_ECHO_INPUT) }.ok()?;
        Some(Self { handle, mode })
    }
}

#[cfg(windows)]
impl Drop for EchoOff {
    fn drop(&mut self) {
        // SAFETY: `handle` is this process's console input handle, still open; `mode` is the
        // mode it had before echo went off.
        let _ = unsafe { windows::Win32::System::Console::SetConsoleMode(self.handle, self.mode) };
    }
}

#[cfg(not(any(unix, windows)))]
impl EchoOff {
    pub fn new() -> Option<Self> {
        None
    }
}
