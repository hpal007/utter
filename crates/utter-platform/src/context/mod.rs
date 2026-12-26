//! What is on screen around a dictation: the app in front, the focused field and the text around
//! its cursor, and reading the field back after a paste (reference/guides/os-integration.md
//! §4–5). Accessibility on macOS; UI Automation on Windows, on one MTA thread with 250 ms
//! timeouts.
//!
//! Text read here is private: callers log only lengths and counts.
//!
//! Writing a dictation into the field while it is spoken is macOS-only: UI Automation can read
//! a field but not insert into it.

use std::time::Duration;

use utter_core::meetings::call_mute::CallMic;

#[cfg(target_os = "macos")]
mod macos;
mod png;
#[cfg(windows)]
mod windows;

#[cfg(target_os = "macos")]
use macos as os;
#[cfg(windows)]
use windows as os;

/// Other OSes: no app is in front and nothing can be read.
#[cfg(not(any(target_os = "macos", windows)))]
mod os {
    use super::{App, Comparison, FieldNow, FieldText, FrontWindow, ReadBack, Target};
    use std::time::Duration;

    #[derive(Debug)]
    pub(super) struct Field;

    #[derive(Debug)]
    pub(super) struct CallMicReader;

    impl CallMicReader {
        pub(super) fn new(_: &str) -> Self {
            Self
        }
        pub(super) fn read(&mut self) -> super::CallMicRead {
            super::CallMicRead::default()
        }
    }

    #[derive(Debug)]
    pub(super) struct CallWindowReader;

    impl CallWindowReader {
        pub(super) fn new(_: &str) -> Self {
            Self
        }
        pub(super) fn read(&mut self) -> Option<Vec<super::AxWindow>> {
            None
        }
    }

    pub(super) fn secure_input() -> bool {
        false
    }

    pub(super) fn return_keyboard() {}

    pub(super) fn front_app() -> Option<App> {
        None
    }
    pub(super) fn front_window() -> Option<FrontWindow> {
        None
    }
    pub(super) fn app_icon_png(_: &str, _: u32) -> Option<Vec<u8>> {
        None
    }
    pub(super) fn running_apps() -> Vec<App> {
        Vec::new()
    }
    pub(super) fn browser_windows(_: &str) -> Vec<super::BrowserWindow> {
        Vec::new()
    }
    pub(super) fn app_name(_: &str) -> Option<String> {
        None
    }
    pub(super) fn read_around_cursor(_: &App, _: usize, _: bool, _: Duration) -> FieldText {
        FieldText::default()
    }
    pub(super) fn target(_: u32, _: bool) -> Option<Target> {
        None
    }
    pub(super) fn compare(_: &Target, _: &Target) -> Comparison {
        Comparison::default()
    }
    pub(super) fn read_back(_: &Target, _: &str) -> ReadBack {
        ReadBack::default()
    }
    pub(super) fn read_field(_: &Target, _: usize) -> FieldNow {
        FieldNow::default()
    }
}

/// An app: the one in front, or a running one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct App {
    /// The bundle identifier on macOS, the lower-cased executable name on Windows.
    pub id: Option<String>,
    /// Its display name.
    pub name: Option<String>,
    pub pid: u32,
}

/// Whether the focused element takes typed text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Editable {
    Yes,
    No,
    /// The OS could not tell (an app that does not describe itself or did not answer, an Electron
    /// app that did not show its tree, Utter's own window). Treated as a field, so the paste goes
    /// ahead rather than making the user paste by hand.
    Unknown,
}

/// What kind of element is focused, for the log; never its text.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FieldKind {
    /// The Accessibility role, or the UI Automation control type.
    pub role: String,
    /// UI Automation's framework (`Win32`, `Chrome`, `XAML`); `None` on macOS.
    pub framework: Option<String>,
    /// Which rule decided `Editable`.
    pub why: &'static str,
}

/// The text read around the cursor.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FieldText {
    pub before: String,
    pub selected: String,
    pub after: String,
    /// Short strings from the focused window's elements, for the proper-noun filter.
    pub harvested: Vec<String>,
    /// Whether it is a password field, of which nothing is read; `None` when that is not known,
    /// as the app did not answer.
    pub secure: Option<bool>,
    /// A focused element was found.
    pub found: bool,
    pub editable: bool,
    /// How the text was read (`range`, `value`, `text pattern`, `none`), for the log.
    pub how: &'static str,
}

/// The field a dictation is meant for, as it was at one moment.
#[derive(Debug)]
pub struct Target {
    pub app: App,
    pub editable: Editable,
    pub kind: FieldKind,
    /// Whether it is a password field: nothing typed into one may be kept or sent anywhere.
    /// `None` when that is not known, as the app did not answer.
    pub secure: Option<bool>,
    /// The app answered. One that did not is pasted into, but may take the paste late or not at
    /// all.
    pub answered: bool,
    field: Option<os::Field>,
}

impl Target {
    /// Whether text may go here: anything but a known non-text element.
    pub fn takes_text(&self) -> bool {
        self.editable != Editable::No
    }
}

/// Two targets compared. A field the OS could not read counts as unchanged, so only a change
/// actually seen stops the paste.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Comparison {
    pub app_same: bool,
    pub window_same: bool,
    pub field_same: bool,
}

/// The field's contents read after a paste.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ReadBack {
    /// The text where the paste should be, read by range.
    pub at_range: Option<String>,
    /// The field's whole value when that is all that could be read. On Windows, the field's
    /// whole text and the text either side of the caret, separated by a NUL, since the caret
    /// Chromium reports just after a paste can be stale.
    pub whole_value: Option<String>,
    /// How it was read, for the log.
    pub how: &'static str,
}

/// What the field a dictation went into holds now, read for the correction watch.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FieldNow {
    /// The field could be read at all: it was kept when the dictation was pasted.
    pub held: bool,
    /// Whether the focused element is still this field; `None` when the OS could not tell.
    pub focused: Option<bool>,
    /// A password field: nothing was read.
    pub secure: bool,
    /// The field answered the read, so empty text means it is empty, not that the read failed
    /// or timed out.
    pub answered: bool,
    /// The text before the cursor, the selection and the text after it, each side up to the
    /// bound, joined.
    pub around: String,
    /// The field's last characters, twice the bound, for a field whose cursor has moved away
    /// from the dictation.
    pub tail: String,
    /// How it was read, for the log.
    pub how: &'static str,
}

/// Whether secure keyboard entry is on, so keystrokes and writes go to a password prompt;
/// false where the OS has no such state.
pub fn secure_input() -> bool {
    os::secure_input()
}

/// The app holding secure input, best effort: the pid the OS records may be stale or a
/// parent's. `None` when none is recorded or the OS has no such state.
pub fn secure_input_holder() -> Option<App> {
    #[cfg(target_os = "macos")]
    {
        macos::secure_input_holder()
    }
    #[cfg(not(target_os = "macos"))]
    {
        None
    }
}

/// Asks every Electron app for its accessibility tree when it launches, when it comes forward,
/// and when this is first called, so its focused field is readable by the first dictation.
/// Does nothing on OSes that need no asking.
pub fn watch_electron_apps() {
    #[cfg(target_os = "macos")]
    macos::watch_electron_apps();
}

/// The total time the context read may take.
pub const READ_BUDGET: Duration = Duration::from_millis(400);

/// The app in front, or `None` when nothing is.
pub fn front_app() -> Option<App> {
    os::front_app()
}

/// Gives the keyboard back to the app in front after a click on the overlay took it, so the
/// paste goes there rather than to Utter.
pub fn return_keyboard() {
    os::return_keyboard();
}

/// A rectangle on the desktop: in points from the main screen's top-left corner on macOS, in
/// pixels from the primary screen's on Windows.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Frame {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

impl Frame {
    /// The rectangle's centre.
    pub fn centre(&self) -> (f64, f64) {
        (self.x + self.width / 2.0, self.y + self.height / 2.0)
    }
}

/// The focused window of the app in front.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct FrontWindow {
    pub frame: Option<Frame>,
    pub title: Option<String>,
}

/// The focused window of the app in front: its frame and title, through Accessibility on macOS
/// (nothing without access) and the foreground window on Windows. Blocking, at most 250 ms per
/// Accessibility call.
pub fn front_window() -> Option<FrontWindow> {
    os::front_window()
}

/// Whether the window in front belongs to a process running as administrator while Utter does
/// not: Windows then drops the keys Utter sends it (UIPI), so the words are offered instead
/// (os-integration.md §2). Always false on macOS.
pub fn front_window_elevated() -> bool {
    #[cfg(windows)]
    {
        os::front_window_elevated()
    }
    #[cfg(not(windows))]
    {
        false
    }
}

/// The icon of the app `id` names (its bundle identifier on macOS, its lower-cased executable
/// on Windows) as a PNG about `side` pixels square; `None` when the app is not found here.
/// Blocking.
pub fn app_icon_png(id: &str, side: u32) -> Option<Vec<u8>> {
    if id.is_empty() {
        return None;
    }
    os::app_icon_png(id, side)
}

/// The name of the app `id` names (a bundle identifier on macOS, an executable name on
/// Windows), running or not; `None` when it is not found here. Blocking.
pub fn app_name(id: &str) -> Option<String> {
    if id.is_empty() {
        return None;
    }
    os::app_name(id)
}

/// A browser window's address and title, for recognising a meeting in a browser.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BrowserWindow {
    pub address: Option<String>,
    pub title: Option<String>,
}

/// The windows of the running app `id`. On macOS they are read through Accessibility, its tree
/// asked for once per process, and none without Accessibility; each read can wait 0.25 s, so
/// never call it on the main thread. On Windows only their titles are read.
pub fn browser_windows(id: &str) -> Vec<BrowserWindow> {
    os::browser_windows(id)
}

/// What reading a call app's mute control found, so your side of a meeting is silenced while
/// you are muted in the call.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct CallMicRead {
    /// What its mute controls say together; `None` when none was read.
    pub mic: Option<CallMic>,
    /// When it searched and found no mute control, the words on the controls that mention the
    /// microphone, for the log.
    pub seen: Vec<String>,
    /// When it searched, how many elements it looked at and for how long.
    pub searched: Option<(usize, Duration)>,
    /// When it searched, each mute control found and what it said, for the log: its role, its
    /// words and its state.
    pub matched: Vec<String>,
}

/// The mute control of the call app `id` and its helpers, found by a search of their menus and
/// windows at most every 2 s, then read on its own; nothing without Accessibility, and on Windows
/// for now. Blocking: a search can take 1.5 s.
#[derive(Debug)]
pub struct CallMicReader(os::CallMicReader);

impl CallMicReader {
    pub fn new(id: &str) -> Self {
        Self(os::CallMicReader::new(id))
    }

    pub fn read(&mut self) -> CallMicRead {
        self.0.read()
    }
}

pub use utter_core::meetings::call_window::AxWindow;

/// The windows of the call app `id` and its helpers, copied out of Accessibility so who the
/// call shows talking can be read; `None` without Accessibility, and on Windows for now.
/// Blocking: a reading can take 0.4 s.
#[derive(Debug)]
pub struct CallWindowReader(os::CallWindowReader);

impl CallWindowReader {
    pub fn new(id: &str) -> Self {
        Self(os::CallWindowReader::new(id))
    }

    pub fn read(&mut self) -> Option<Vec<AxWindow>> {
        self.0.read()
    }
}

/// The apps with a window, sorted by name, without Utter itself.
pub fn running_apps() -> Vec<App> {
    let own = std::process::id();
    let mut apps: Vec<App> = os::running_apps()
        .into_iter()
        .filter(|app| app.pid != own && app.id.is_some())
        .collect();
    apps.sort_by_key(|app| app.name.clone().unwrap_or_default().to_lowercase());
    apps.dedup_by(|a, b| a.id == b.id);
    apps
}

/// Reads up to `bound` characters either side of the cursor in `app`'s focused field, and,
/// with `harvest`, short strings from its window, within `budget`. Blocking. The caller has
/// already checked the app may be read (not Utter itself).
pub fn read_around_cursor(app: &App, bound: usize, harvest: bool, budget: Duration) -> FieldText {
    os::read_around_cursor(app, bound, harvest, budget)
}

/// The focused field in front now. `wake` gives an Electron app on macOS up to 0.5 s to build
/// its accessibility tree. Blocking.
pub fn target(wake: bool) -> Option<Target> {
    os::target(std::process::id(), wake)
}

/// Compares the target at key-up with the one in front now.
pub fn compare(before: &Target, now: &Target) -> Comparison {
    os::compare(before, now)
}

/// Reads the field `target` holds, as it is now, up to `bound` characters either side of the
/// cursor and twice that from its end. Blocking.
pub fn read_field(target: &Target, bound: usize) -> FieldNow {
    os::read_field(target, bound)
}

/// Reads `target` back after `written` was pasted into it. Blocking.
pub fn read_back(target: &Target, written: &str) -> ReadBack {
    os::read_back(target, written)
}
