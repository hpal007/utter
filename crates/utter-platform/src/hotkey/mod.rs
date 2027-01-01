//! The global key listener: `handy-keys` hears the keys on both OSes and the matcher in
//! `utter_core::shortcuts` turns them into shortcut events for the dictation controller
//! (reference/guides/os-integration.md, "Hotkeys").

mod hardware;
pub mod keys;
#[cfg(target_os = "macos")]
mod secure_input;

use std::collections::BTreeSet;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use handy_keys::{BlockingHotkeys, Hotkey, Key, KeyEvent, KeyboardListener};
use utter_core::shortcuts::binding::{Binding, Modifiers, Os, codes};
use utter_core::shortcuts::matcher::{self, InputEvent, InputState};
use utter_core::shortcuts::secure_input_fallback::{self, Role};

pub use utter_core::shortcuts::matcher::ShortcutEvent;

/// The bindings the listener matches, one per shortcut role.
pub type Config = matcher::Configuration;

/// Events the listener reports, on its own thread.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HotkeyEvent {
    /// A role's shortcut went down or up; `at` is when the key event arrived.
    Shortcut { event: ShortcutEvent, at: Instant },
    /// Return with no modifier held, which the correction watch counts as a send.
    Return,
    /// Escape went down; consumed only while `set_escape_consumed` says so.
    Escape { at: Instant },
    /// ⌥↩ (`yes`) or ⌥⎋ went down while the overlay asks something; heard and consumed only
    /// while `set_answer_keys_consumed` says so.
    Answer { yes: bool },
}

/// Progress of the shortcut recorder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Recorded {
    /// The binding the keys held so far make, if any.
    Pending(Option<Binding>),
    /// Saved with Return; `None` when cancelled.
    Finished(Option<Binding>),
}

#[derive(Debug, thiserror::Error)]
pub enum HotkeyError {
    #[error("Utter needs Accessibility access to hear the key")]
    AccessibilityNotGranted,
    #[error("the key listener stopped: {0}")]
    Backend(String),
}

/// This OS, for naming keys in bindings.
pub const OS: Os = if cfg!(windows) { Os::Windows } else { Os::Mac };

/// The presets offered for every role: Right Option, Fn and F5 on macOS; Right Alt, Right
/// Ctrl and F5 on Windows, which never reports Fn.
pub fn presets() -> Vec<Binding> {
    if cfg!(windows) {
        vec![
            Binding::modifier_key(codes::RIGHT_OPTION),
            Binding::modifier_key(codes::RIGHT_CONTROL),
            Binding::key(codes::F5, Modifiers::NONE),
        ]
    } else {
        vec![
            Binding::modifier_key(codes::RIGHT_OPTION),
            Binding::modifier_key(codes::FUNCTION),
            Binding::key(codes::F5, Modifiers::NONE),
        ]
    }
}

/// The hold key a new install listens for: Right Option, Right Alt on Windows.
pub fn default_hold() -> Binding {
    Binding::modifier_key(codes::RIGHT_OPTION)
}

/// The note pop-up's key on a new install: ⌥S on macOS; none on Windows, where Alt+S is other
/// apps' own (Outlook sends the mail with it). The tray's menu opens the pop-up there, and
/// Settings sets a key.
pub fn default_note() -> Binding {
    if cfg!(windows) {
        Binding::DISABLED
    } else {
        Binding::key(codes::S, Modifiers::OPTION)
    }
}

/// Tap to Toggle on a new install: the hold key with Command on macOS; off on Windows, which
/// has no Command key to pair it with.
pub fn default_toggle() -> Binding {
    if cfg!(windows) {
        Binding::DISABLED
    } else {
        default_hold().with_added_modifiers(Modifiers::COMMAND)
    }
}

/// Whether a binding names keys this OS reports (Windows never reports Fn).
pub fn can_listen_for(binding: &Binding) -> bool {
    !(cfg!(windows) && binding.uses_fn_key())
}

/// Whether Escape is currently consumed.
static ESCAPE_CONSUMED: AtomicBool = AtomicBool::new(false);
/// Whether ⌥↩ and ⌥⎋ answer the overlay, and are consumed.
static ANSWER_KEYS_CONSUMED: AtomicBool = AtomicBool::new(false);
/// The running listener's id and control channel.
static CONTROL: Mutex<Option<(u64, Sender<Control>)>> = Mutex::new(None);
/// The id given to the last listener started.
static LISTENERS: AtomicU64 = AtomicU64::new(0);

/// Consumes Escape, or lets it through again. On while a toggle recording or its pending start
/// can be cancelled.
pub fn set_escape_consumed(consumed: bool) {
    if ESCAPE_CONSUMED.swap(consumed, Ordering::SeqCst) != consumed {
        send(Control::Escape);
    }
}

/// Lets ⌥↩ and ⌥⎋ answer what the overlay asks, keeping them from the focused app, or lets them
/// through again. On only while the overlay asks something.
pub fn set_answer_keys_consumed(consumed: bool) {
    if ANSWER_KEYS_CONSUMED.swap(consumed, Ordering::SeqCst) != consumed {
        send(Control::Escape);
    }
}

/// Ends whatever the modifier key `code` holds, as its release would, once the hardware says it
/// is up. On macOS the listener then restarts, since `handy-keys` keeps the key held there until
/// its next edge.
pub fn release_modifier(code: u16) {
    send(Control::Release(code));
}

/// Whether the hardware has either side of modifier `code` down now; `None` where it cannot
/// tell (Fn, Windows, other OSes).
pub fn modifier_is_down(code: u16) -> Option<bool> {
    hardware::modifier_is_down(code)
}

fn send(control: Control) {
    if let Some((_, sender)) = CONTROL
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .as_ref()
    {
        let _ = sender.send(control);
    }
}

/// Points `send` at a new listener's `control`, then has it read what to consume with
/// `read_flags`: a change from then on reaches its channel, and one before is in the flags it
/// reads. Gives the listener's id.
fn take_control(control: Sender<Control>, read_flags: impl FnOnce()) -> u64 {
    let id = LISTENERS.fetch_add(1, Ordering::SeqCst) + 1;
    *CONTROL.lock().unwrap_or_else(PoisonError::into_inner) = Some((id, control));
    read_flags();
    id
}

/// How often the listener thread stops waiting for key events to check its control channel.
const POLL: Duration = Duration::from_millis(20);

/// A message to the listener thread.
enum Control {
    Config(Box<Config>),
    Escape,
    Release(u16),
    Record(Box<dyn Fn(Recorded) + Send>),
    StopRecording {
        save: bool,
    },
    /// A secure-input hotkey went down or up.
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    Secure {
        role: Role,
        pressed: bool,
        at: Instant,
    },
    Stop,
}

/// Listens for every shortcut, Return and Escape; consumes the shortcuts' keys while bound and
/// reports them on its own thread. Dropping it stops listening.
pub struct KeyListener {
    id: u64,
    control: Sender<Control>,
    thread: Option<JoinHandle<()>>,
}

impl std::fmt::Debug for KeyListener {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("KeyListener").finish_non_exhaustive()
    }
}

impl KeyListener {
    /// Starts the `handy-keys` tap or hook and a `utter-hotkey` thread that calls `on_event`.
    /// On macOS this fails with `AccessibilityNotGranted` until access is granted; start it
    /// again once it is (os-integration.md, pitfall 23).
    pub fn start(
        config: Config,
        on_event: impl Fn(HotkeyEvent) + Send + 'static,
    ) -> Result<Self, HotkeyError> {
        let blocking: BlockingHotkeys = Arc::new(Mutex::new(blocked(
            &config,
            ESCAPE_CONSUMED.load(Ordering::SeqCst),
        )));
        let listener =
            KeyboardListener::new_with_blocking(Arc::clone(&blocking)).map_err(backend_error)?;
        let (control, controls) = mpsc::channel();
        let listener_thread = ListenerThread {
            listener,
            blocking,
            config,
            state: InputState::default(),
            tracker: Tracker::default(),
            recorder: None,
            on_event: Box::new(on_event),
            secure_held: secure_input_fallback::Held::default(),
            #[cfg(windows)]
            bypassed: 0,
            #[cfg(target_os = "macos")]
            secure: secure_input::Watcher::start(),
        };
        let id = take_control(control.clone(), || listener_thread.set_blocking());
        // Dropped if the thread cannot start, which gives the control channel up again.
        let mut started = Self {
            id,
            control,
            thread: None,
        };
        started.thread = Some(
            thread::Builder::new()
                .name("utter-hotkey".into())
                .spawn(move || listener_thread.run(&controls))
                .map_err(|e| HotkeyError::Backend(e.to_string()))?,
        );
        Ok(started)
    }

    /// Matches `config` from now on; a shortcut held when the bindings change ends.
    pub fn set_config(&self, config: Config) {
        let _ = self.control.send(Control::Config(Box::new(config)));
    }

    /// Records a shortcut instead of matching until it is finished: nothing is consumed and no
    /// shortcut runs meanwhile.
    pub fn record(&self, on_update: impl Fn(Recorded) + Send + 'static) {
        let _ = self.control.send(Control::Record(Box::new(on_update)));
    }

    /// Ends the recording, keeping what it has when `save`.
    pub fn stop_recording(&self, save: bool) {
        let _ = self.control.send(Control::StopRecording { save });
    }
}

impl Drop for KeyListener {
    fn drop(&mut self) {
        let _ = self.control.send(Control::Stop);
        let mut current = CONTROL.lock().unwrap_or_else(PoisonError::into_inner);
        if current.as_ref().is_some_and(|(id, _)| *id == self.id) {
            *current = None;
        }
        drop(current);
        if let Some(thread) = self.thread.take()
            && thread.thread().id() != thread::current().id()
        {
            let _ = thread.join();
        }
    }
}

/// The hotkeys `handy-keys` consumes for `config`, and Escape when asked.
fn blocked(config: &Config, escape: bool) -> std::collections::HashSet<Hotkey> {
    let mut set: std::collections::HashSet<Hotkey> = config
        .all_bindings()
        .filter(|b| can_listen_for(b))
        .flat_map(keys::hotkeys_for)
        .collect();
    if escape {
        set.insert(Hotkey {
            modifiers: handy_keys::Modifiers::empty(),
            key: Some(Key::Escape),
        });
    }
    if ANSWER_KEYS_CONSUMED.load(Ordering::SeqCst) {
        for key in [Key::Return, Key::Escape] {
            set.insert(Hotkey {
                modifiers: handy_keys::Modifiers::OPT,
                key: Some(key),
            });
        }
    }
    set
}

fn backend_error(error: handy_keys::Error) -> HotkeyError {
    match error {
        handy_keys::Error::AccessibilityNotGranted => HotkeyError::AccessibilityNotGranted,
        other => HotkeyError::Backend(other.to_string()),
    }
}

/// The modifiers and keys `handy-keys` has reported down, used to turn its events into the
/// matcher's and to catch a lost key-up.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
struct Tracker {
    /// Side modifiers down, not counting Fn.
    sides: BTreeSet<u16>,
    fn_down: bool,
    keys: BTreeSet<u16>,
    /// Side modifiers held when the listener restarted. On macOS `handy-keys` toggles a
    /// modifier's bit on each edge, so it reports these inverted until a key event makes it read
    /// the OS's flags again. Windows sets and clears the bit per edge, so nothing is inverted.
    inverted: BTreeSet<u16>,
}

impl Tracker {
    fn held(&self, sides: &BTreeSet<u16>) -> BTreeSet<u16> {
        let mut all = sides.clone();
        if self.fn_down {
            all.insert(codes::FUNCTION);
        }
        all
    }

    /// The matcher's events for one `handy-keys` event. A modifier set that disagrees with what
    /// was reported before (it reconciled with the OS after a lost edge) comes first as a
    /// snapshot; a repeat of a held modifier, or the release of one not held, yields nothing.
    fn translate(&mut self, event: &KeyEvent) -> Vec<InputEvent> {
        // `handy-keys` reads the OS's flags on a key event, so nothing is inverted after one.
        if event.key.is_some() {
            self.inverted.clear();
        }
        let mut reported = keys::side_codes(event.modifiers);
        for code in &self.inverted {
            if !reported.remove(code) {
                reported.insert(*code);
            }
        }
        let mut out = Vec::new();
        match (event.key, event.changed_modifier) {
            (None, Some(changed)) => {
                let Some(code) = keys::modifier_code(changed) else {
                    return out;
                };
                let down = event.is_key_down != self.inverted.contains(&code);
                // Another modifier's edge carries Fn's real state from the OS's flags, which
                // catches a lost Fn edge. Key events are not used: macOS also sets the Fn flag
                // for arrow and function keys.
                let fn_now = event.modifiers.contains(handy_keys::Modifiers::FN);
                if code != codes::FUNCTION && fn_now != self.fn_down {
                    self.fn_down = fn_now;
                    out.push(InputEvent::ModifierChanged {
                        key_code: codes::FUNCTION,
                        is_down: fn_now,
                    });
                }
                if code == codes::FUNCTION {
                    if self.fn_down != down {
                        self.fn_down = down;
                        out.push(InputEvent::ModifierChanged {
                            key_code: code,
                            is_down: down,
                        });
                    }
                    return out;
                }
                if down == self.sides.contains(&code) {
                    return out;
                }
                let mut before = reported.clone();
                if down {
                    before.remove(&code);
                } else {
                    before.insert(code);
                }
                if before != self.sides {
                    out.push(InputEvent::ModifierSnapshot(self.held(&before)));
                }
                self.sides = reported;
                out.push(InputEvent::ModifierChanged {
                    key_code: code,
                    is_down: down,
                });
            }
            (key, _) => {
                if reported != self.sides {
                    out.push(InputEvent::ModifierSnapshot(self.held(&reported)));
                    self.sides = reported;
                }
                let Some(code) = key.and_then(keys::key_code) else {
                    return out;
                };
                let down = event.is_key_down;
                let is_repeat = down && self.keys.contains(&code);
                if down {
                    self.keys.insert(code);
                } else {
                    self.keys.remove(&code);
                }
                out.push(InputEvent::KeyChanged {
                    key_code: code,
                    is_down: down,
                    is_repeat,
                });
            }
        }
        out
    }

    /// The listener restarted: nothing counts as held, and on macOS the side modifiers held now
    /// read inverted until the next key event.
    fn reset(&mut self) {
        let held = std::mem::take(&mut self.sides);
        *self = Self {
            inverted: if cfg!(target_os = "macos") {
                held
            } else {
                BTreeSet::new()
            },
            ..Self::default()
        };
    }
}

/// The shortcut being recorded.
struct Recorder {
    state: InputState,
    current: Option<Binding>,
    on_update: Box<dyn Fn(Recorded) + Send>,
}

impl Recorder {
    /// Takes one input event; `Some` once finished, holding the binding to keep (if any).
    fn take(&mut self, event: &InputEvent) -> Option<Option<Binding>> {
        let reduced = matcher::reduce(&self.state, event, &Config::default());
        self.state = reduced.state;
        let pressed = &self.state.pressed_modifier_key_codes;
        match event {
            InputEvent::ModifierChanged {
                key_code,
                is_down: true,
            } => {
                if let Some(binding) = Binding::from_modifier_key_code(*key_code, pressed, true) {
                    self.current = Some(binding);
                    (self.on_update)(Recorded::Pending(self.current.clone()));
                }
                None
            }
            InputEvent::KeyChanged {
                key_code,
                is_down: true,
                is_repeat,
            } => {
                let enter = matches!(*key_code, codes::RETURN | codes::KEYPAD_ENTER);
                // Escape cancels, whatever is pending.
                if *key_code == codes::ESCAPE {
                    return Some(None);
                }
                // Enter saves even when read as a repeat, since a key-up the hook missed leaves it
                // held here.
                if enter && self.current.is_some() {
                    return Some(self.current.clone());
                }
                if *is_repeat {
                    return None;
                }
                if let Some(binding) = Binding::from_key(*key_code, pressed) {
                    self.current = Some(binding);
                    (self.on_update)(Recorded::Pending(self.current.clone()));
                }
                None
            }
            _ => None,
        }
    }
}

/// What key `code` pressed with no modifier held reports: Return or Escape. With one held it is
/// another shortcut (⌘⌥⎋ opens Force Quit), which must not cancel a dictation.
fn plain_key(code: u16, state: &InputState, at: Instant) -> Option<HotkeyEvent> {
    if !state.pressed_modifier_key_codes.is_empty() {
        return None;
    }
    match code {
        codes::RETURN | codes::KEYPAD_ENTER => Some(HotkeyEvent::Return),
        codes::ESCAPE => Some(HotkeyEvent::Escape { at }),
        _ => None,
    }
}

/// State of the `utter-hotkey` thread, which reads key events and controls.
struct ListenerThread {
    listener: KeyboardListener,
    blocking: BlockingHotkeys,
    config: Config,
    state: InputState,
    tracker: Tracker,
    recorder: Option<Recorder>,
    on_event: Box<dyn Fn(HotkeyEvent) + Send>,
    /// The holds a secure-input hotkey started.
    secure_held: secure_input_fallback::Held,
    /// Consecutive checks that read the hold key as down to the OS though the hook swallows it.
    #[cfg(windows)]
    bypassed: u8,
    /// Registers the keyed shortcuts as Carbon hotkeys while secure input is on, since the event
    /// tap then sees only modifier changes.
    #[cfg(target_os = "macos")]
    secure: secure_input::Watcher,
}

impl ListenerThread {
    fn run(mut self, controls: &Receiver<Control>) {
        let mut idle: u32 = 0;
        loop {
            loop {
                match controls.try_recv() {
                    Ok(Control::Stop) | Err(mpsc::TryRecvError::Disconnected) => return,
                    Ok(control) => self.control(control),
                    Err(mpsc::TryRecvError::Empty) => break,
                }
            }
            match self.listener.recv_timeout(POLL) {
                Ok(event) => {
                    self.key_event(&event, Instant::now());
                    idle = 0;
                }
                Err(handy_keys::Error::Timeout) => {
                    // A heartbeat about every 10 s with no key.
                    idle += 1;
                    if idle.is_multiple_of(500) {
                        tracing::debug!("key listener waiting");
                    }
                    #[cfg(windows)]
                    if idle.is_multiple_of(10) {
                        self.watch_hook();
                    }
                }
                Err(error) => {
                    tracing::warn!(%error, "key listener stopped");
                    return;
                }
            }
        }
    }

    fn control(&mut self, control: Control) {
        match control {
            Control::Config(config) => {
                if *config != self.config {
                    self.config = *config;
                    // What the old bindings held ends; keys held now count only once pressed again.
                    self.reset(Instant::now());
                    self.set_blocking();
                }
            }
            Control::Escape => self.set_blocking(),
            Control::Release(code) => {
                self.apply(
                    &InputEvent::ModifierChanged {
                        key_code: code,
                        is_down: false,
                    },
                    Instant::now(),
                );
                self.tracker.sides.remove(&code);
                if code == codes::FUNCTION {
                    self.tracker.fn_down = false;
                }
                if cfg!(target_os = "macos") {
                    self.restart();
                }
            }
            Control::Record(on_update) => {
                tracing::debug!("recording keys");
                self.reset(Instant::now());
                self.recorder = Some(Recorder {
                    state: InputState::default(),
                    current: None,
                    on_update,
                });
                self.set_blocking();
            }
            Control::StopRecording { save } => {
                if let Some(recorder) = self.recorder.take() {
                    let kept = recorder.current.clone().filter(|_| save);
                    (recorder.on_update)(Recorded::Finished(kept));
                    self.set_blocking();
                }
            }
            Control::Secure { role, pressed, at } => {
                if self.recorder.is_some() {
                    return;
                }
                if role == Role::Escape {
                    if pressed {
                        (self.on_event)(HotkeyEvent::Escape { at });
                    }
                    return;
                }
                let events = self.secure_held.hotkey(role, pressed);
                self.report_secure(events, at);
            }
            Control::Stop => {}
        }
    }

    /// Updates the keys `handy-keys` consumes, and the secure-input hotkeys; none while recording
    /// a shortcut.
    fn set_blocking(&self) {
        let escape = ESCAPE_CONSUMED.load(Ordering::SeqCst);
        let set = if self.recorder.is_some() {
            Default::default()
        } else {
            blocked(&self.config, escape)
        };
        *self.blocking.lock().unwrap_or_else(PoisonError::into_inner) = set;
        #[cfg(target_os = "macos")]
        self.secure.set(if self.recorder.is_some() {
            Vec::new()
        } else {
            secure_input_fallback::registrations(&self.config, escape)
        });
    }

    /// Replaces a dead key hook. Windows silently drops a low-level hook that keeps missing its
    /// deadline; then the hold key, which a live hook swallows, reads as down to the OS and no
    /// key reaches us. After two such reads in a row (about 0.4 s) a new hook is started and the
    /// old one is leaked, since its thread may never end. A hold key the hook heard pressed
    /// proves nothing: `handy-keys` swallows only a modifier's first key-down, so its
    /// auto-repeats reach the OS.
    #[cfg(windows)]
    fn watch_hook(&mut self) {
        let hold = &self.config.hold;
        let heard_down = self
            .state
            .pressed_modifier_key_codes
            .contains(&hold.key_code)
            || self.state.pressed_key_codes.contains(&hold.key_code);
        let bypassed = self.recorder.is_none()
            && hold.kind != utter_core::shortcuts::binding::Kind::Disabled
            && !heard_down
            && hardware::key_reads_down(hold.key_code) == Some(true);
        self.bypassed = if bypassed {
            self.bypassed.saturating_add(1)
        } else {
            0
        };
        if self.bypassed < 2 {
            return;
        }
        self.bypassed = 0;
        self.set_blocking();
        match KeyboardListener::new_with_blocking(Arc::clone(&self.blocking)) {
            Ok(listener) => {
                std::mem::forget(std::mem::replace(&mut self.listener, listener));
                self.tracker.reset();
                self.reset(Instant::now());
                tracing::warn!("the key hook stopped hearing keys; a new one listens");
            }
            Err(error) => {
                tracing::warn!(%error, "the key hook stopped hearing keys and was not restarted")
            }
        }
    }

    /// Restarts the `handy-keys` listener, so its own idea of what is held starts empty.
    fn restart(&mut self) {
        self.set_blocking();
        match KeyboardListener::new_with_blocking(Arc::clone(&self.blocking)) {
            Ok(listener) => {
                self.listener = listener;
                self.tracker.reset();
                // What was active ends as if released, as after a configuration change.
                self.reset(Instant::now());
                tracing::info!("key listener started afresh");
            }
            Err(error) => tracing::warn!(%error, "key listener not restarted"),
        }
    }

    fn key_event(&mut self, event: &KeyEvent, at: Instant) {
        // Logs the modifiers and whether another key was involved, never which key, so nothing
        // typed is logged.
        tracing::debug!(
            modifiers = ?event.modifiers,
            other_key = event.key.is_some(),
            down = event.is_key_down,
            "key event"
        );
        let inputs = self.tracker.translate(event);
        if let Some(recorder) = self.recorder.as_mut() {
            // Only while recording a shortcut, so these are its keys, not typed text.
            tracing::debug!(?inputs, pending = ?recorder.current, "recording input");
            for input in &inputs {
                if let Some(finished) = recorder.take(input) {
                    tracing::debug!(kept = finished.is_some(), "recording finished");
                    (recorder.on_update)(Recorded::Finished(finished));
                    self.recorder = None;
                    self.set_blocking();
                    tracing::debug!("listening again");
                    break;
                }
            }
            return;
        }
        for input in &inputs {
            self.apply(input, at);
            if let InputEvent::KeyChanged {
                key_code,
                is_down: false,
                ..
            } = input
            {
                let events = self.secure_held.key_up(*key_code, &self.config);
                self.report_secure(events, at);
            }
            if let InputEvent::KeyChanged {
                key_code,
                is_down: true,
                is_repeat: false,
            } = input
            {
                if let Some(yes) = self.answer(*key_code) {
                    (self.on_event)(HotkeyEvent::Answer { yes });
                    continue;
                }
                if let Some(event) = plain_key(*key_code, &self.state, at) {
                    (self.on_event)(event);
                }
            }
        }
    }

    /// What key `code` answers, pressed with Option alone while the overlay asks: yes for
    /// Return, no for Escape.
    fn answer(&self, code: u16) -> Option<bool> {
        let held = &self.state.pressed_modifier_key_codes;
        let option_alone = !held.is_empty()
            && held
                .iter()
                .all(|c| matches!(*c, codes::OPTION | codes::RIGHT_OPTION));
        if !option_alone || !ANSWER_KEYS_CONSUMED.load(Ordering::SeqCst) {
            return None;
        }
        match code {
            codes::RETURN | codes::KEYPAD_ENTER => Some(true),
            codes::ESCAPE => Some(false),
            _ => None,
        }
    }

    /// Ends every hold, both the matcher's and the secure-input hotkeys'.
    fn reset(&mut self, at: Instant) {
        self.apply(&InputEvent::BackendReset, at);
        let events = self.secure_held.end_all();
        self.report_secure(events, at);
    }

    /// Reports the events from a secure-input hotkey, or from the key-up that stands in for its
    /// release.
    fn report_secure(&self, events: Vec<ShortcutEvent>, at: Instant) {
        for event in events {
            (self.on_event)(HotkeyEvent::Shortcut { event, at });
        }
    }

    /// Runs the matcher and reports what it fired.
    fn apply(&mut self, input: &InputEvent, at: Instant) {
        let result = matcher::reduce(&self.state, input, &self.config);
        self.state = result.state;
        for event in result.events {
            (self.on_event)(HotkeyEvent::Shortcut { event, at });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use handy_keys::Modifiers as Sides;

    fn modifier(held: Sides, down: bool, changed: Sides) -> KeyEvent {
        KeyEvent {
            modifiers: held,
            key: None,
            is_key_down: down,
            changed_modifier: Some(changed),
        }
    }

    fn key(held: Sides, key: Key, down: bool) -> KeyEvent {
        KeyEvent {
            modifiers: held,
            key: Some(key),
            is_key_down: down,
            changed_modifier: None,
        }
    }

    /// The matcher's events for `events` under `config`.
    fn run(config: &Config, events: &[KeyEvent]) -> Vec<ShortcutEvent> {
        let mut tracker = Tracker::default();
        let mut state = InputState::default();
        let mut out = Vec::new();
        for event in events {
            for input in tracker.translate(event) {
                let result = matcher::reduce(&state, &input, config);
                state = result.state;
                out.extend(result.events);
            }
        }
        out
    }

    fn hold(binding: Binding) -> Config {
        Config {
            hold: binding,
            ..Config::default()
        }
    }

    use ShortcutEvent::{HoldActivated, HoldDeactivated};

    #[test]
    fn right_option_presses_and_releases() {
        let r = Sides::OPT_RIGHT;
        let events = [modifier(r, true, r), modifier(Sides::empty(), false, r)];
        assert_eq!(
            run(&hold(default_hold()), &events),
            [HoldActivated, HoldDeactivated]
        );
    }

    #[test]
    fn modifier_repeats_and_stray_releases_are_nothing() {
        let r = Sides::OPT_RIGHT;
        let events = [
            modifier(r, true, r),
            modifier(r, true, r),
            modifier(Sides::empty(), false, r),
            modifier(Sides::empty(), false, r),
        ];
        assert_eq!(
            run(&hold(default_hold()), &events),
            [HoldActivated, HoldDeactivated]
        );
    }

    /// A lost key-up: on macOS `handy-keys` reconciles its modifiers with the event's flags on
    /// the next key event, which no longer holds Right Option, so the hold ends there rather than
    /// at the next Right Option edge.
    #[test]
    fn a_key_event_without_the_held_modifier_ends_the_hold() {
        let r = Sides::OPT_RIGHT;
        let events = [modifier(r, true, r), key(Sides::empty(), Key::A, true)];
        assert_eq!(
            run(&hold(default_hold()), &events),
            [HoldActivated, HoldDeactivated]
        );
    }

    /// A lost Fn key-up: the next modifier edge carries Fn's real state, and the hold ends.
    #[test]
    fn a_lost_fn_release_ends_at_the_next_modifier_edge() {
        let f = Sides::FN;
        let c = Sides::CMD_LEFT;
        let events = [
            modifier(f, true, f),
            // Fn's release was lost; Command's edge reports the flags without Fn.
            modifier(c, true, c),
        ];
        assert_eq!(
            run(&hold(Binding::modifier_key(codes::FUNCTION)), &events),
            [HoldActivated, HoldDeactivated]
        );
    }

    /// macOS sets the Fn flag for arrow keys, so a key event never starts an Fn hold.
    #[test]
    fn an_arrow_key_with_the_fn_flag_is_not_fn() {
        let events = [
            key(Sides::FN, Key::UpArrow, true),
            key(Sides::FN, Key::UpArrow, false),
        ];
        assert_eq!(
            run(&hold(Binding::modifier_key(codes::FUNCTION)), &events),
            []
        );
    }

    /// A modifier held across a listener restart: `handy-keys` reports its release as a press.
    /// That release does nothing; the next press holds and its release ends the hold.
    #[cfg(target_os = "macos")]
    #[test]
    fn a_modifier_held_across_a_restart_is_not_upside_down() {
        let r = Sides::OPT_RIGHT;
        let config = hold(default_hold());
        let mut tracker = Tracker::default();
        let mut state = InputState::default();
        let mut out = Vec::new();
        let mut feed = |tracker: &mut Tracker, event: KeyEvent| {
            for input in tracker.translate(&event) {
                let result = matcher::reduce(&state, &input, &config);
                state = result.state;
                out.extend(result.events);
            }
        };
        // Command is held when the listener restarts.
        feed(
            &mut tracker,
            modifier(Sides::CMD_LEFT, true, Sides::CMD_LEFT),
        );
        tracker.reset();
        // Its release, which the fresh listener reports as a press.
        let c = Sides::CMD_LEFT;
        feed(&mut tracker, modifier(c, true, c));
        // Right Option: the fresh listener still reports Command, inverted.
        feed(&mut tracker, modifier(c | r, true, r));
        feed(&mut tracker, modifier(c, false, r));
        assert_eq!(out, [HoldActivated, HoldDeactivated]);
    }

    /// On Windows `handy-keys` sets and clears a modifier's bit by its edge, so after a restart
    /// the hold key's next press holds and its release ends the hold.
    #[cfg(not(target_os = "macos"))]
    #[test]
    fn a_modifier_held_across_a_restart_reads_the_right_way_up() {
        let r = Sides::OPT_RIGHT;
        let config = hold(default_hold());
        let mut tracker = Tracker::default();
        let mut state = InputState::default();
        let mut out = Vec::new();
        let mut feed = |tracker: &mut Tracker, event: KeyEvent| {
            for input in tracker.translate(&event) {
                let result = matcher::reduce(&state, &input, &config);
                state = result.state;
                out.extend(result.events);
            }
        };
        // Right Option is held when the listener restarts.
        tracker.sides.insert(codes::RIGHT_OPTION);
        tracker.reset();
        assert!(tracker.inverted.is_empty());
        feed(&mut tracker, modifier(r, true, r));
        feed(&mut tracker, modifier(Sides::empty(), false, r));
        assert_eq!(out, [HoldActivated, HoldDeactivated]);
    }

    #[test]
    fn a_held_key_fires_once_a_press() {
        let config = hold(Binding::key(codes::F5, Modifiers::NONE));
        let none = Sides::empty();
        let events = [
            key(none, Key::F5, true),
            key(none, Key::F5, true),
            key(none, Key::F5, false),
            key(none, Key::F5, true),
        ];
        assert_eq!(
            run(&config, &events),
            [HoldActivated, HoldDeactivated, HoldActivated]
        );
    }

    #[test]
    fn the_mac_default_toggle_is_the_hold_key_with_command() {
        let config = Config {
            hold: default_hold(),
            toggle: default_hold().with_added_modifiers(Modifiers::COMMAND),
            note: default_note(),
        };
        let c = Sides::CMD_LEFT;
        let r = Sides::OPT_RIGHT;
        let events = [
            modifier(c, true, c),
            modifier(c | r, true, r),
            modifier(c, false, r),
            modifier(Sides::empty(), false, c),
        ];
        assert_eq!(
            run(&config, &events),
            [
                ShortcutEvent::ToggleActivated,
                HoldActivated,
                HoldDeactivated,
                ShortcutEvent::ToggleDeactivated
            ]
        );
    }

    #[test]
    fn the_recorder_keeps_the_last_chord_and_finishes_on_return() {
        let updates = Arc::new(Mutex::new(Vec::new()));
        let seen = Arc::clone(&updates);
        let mut recorder = Recorder {
            state: InputState::default(),
            current: None,
            on_update: Box::new(move |r| seen.lock().expect("lock").push(r)),
        };
        let mut tracker = Tracker::default();
        let r = Sides::OPT_RIGHT;
        let mut finished = None;
        for event in [
            modifier(r, true, r),
            key(r, Key::Slash, true),
            key(r, Key::Slash, false),
            modifier(Sides::empty(), false, r),
            key(Sides::empty(), Key::Return, true),
        ] {
            for input in tracker.translate(&event) {
                if let Some(done) = recorder.take(&input) {
                    finished = Some(done);
                }
            }
        }
        let slash = Binding::key(44, Modifiers::OPTION).with_exact(&[codes::RIGHT_OPTION]);
        assert_eq!(finished, Some(Some(slash.clone())));
        assert_eq!(
            *updates.lock().expect("lock"),
            [
                Recorded::Pending(Some(
                    Binding::modifier_key(codes::RIGHT_OPTION).with_exact(&[codes::RIGHT_OPTION])
                )),
                Recorded::Pending(Some(slash))
            ]
        );
    }

    /// A hold of Right Alt, then F5 recorded, then Right Alt alone recorded, each recording with
    /// a fresh recorder on one tracker.
    #[test]
    fn right_alt_alone_is_recorded_after_a_hold_and_another_recording() {
        let r = Sides::OPT_RIGHT;
        let mut tracker = Tracker::default();
        let record = |tracker: &mut Tracker, events: &[KeyEvent]| {
            let mut recorder = Recorder {
                state: InputState::default(),
                current: None,
                on_update: Box::new(|_| {}),
            };
            let mut finished = None;
            for event in events {
                for input in tracker.translate(event) {
                    if finished.is_none() {
                        finished = recorder.take(&input);
                    }
                }
            }
            finished
        };
        for event in [modifier(r, true, r), modifier(Sides::empty(), false, r)] {
            tracker.translate(&event);
        }
        let f5 = record(
            &mut tracker,
            &[
                key(Sides::empty(), Key::F5, true),
                key(Sides::empty(), Key::F5, false),
                key(Sides::empty(), Key::Return, true),
            ],
        );
        assert_eq!(f5, Some(Some(Binding::key(codes::F5, Modifiers::NONE))));
        tracker.translate(&key(Sides::empty(), Key::Return, false));
        let right_alt = record(
            &mut tracker,
            &[
                modifier(r, true, r),
                modifier(Sides::empty(), false, r),
                key(Sides::empty(), Key::Return, true),
            ],
        );
        assert_eq!(
            right_alt,
            Some(Some(
                Binding::modifier_key(codes::RIGHT_OPTION).with_exact(&[codes::RIGHT_OPTION])
            ))
        );
    }

    /// The hook missed Enter's key-up after a recording, so the next Enter reads as a repeat; it
    /// still keeps what is pending.
    #[test]
    fn enter_keeps_what_is_pending_after_its_key_up_was_missed() {
        let r = Sides::OPT_RIGHT;
        let mut tracker = Tracker::default();
        tracker.translate(&key(Sides::empty(), Key::Return, true));
        let mut recorder = Recorder {
            state: InputState::default(),
            current: None,
            on_update: Box::new(|_| {}),
        };
        let mut finished = None;
        for event in [
            modifier(r, true, r),
            modifier(Sides::empty(), false, r),
            key(Sides::empty(), Key::Return, true),
        ] {
            for input in tracker.translate(&event) {
                if finished.is_none() {
                    finished = recorder.take(&input);
                }
            }
        }
        assert_eq!(
            finished,
            Some(Some(
                Binding::modifier_key(codes::RIGHT_OPTION).with_exact(&[codes::RIGHT_OPTION])
            ))
        );
    }

    #[test]
    fn escape_cancels_even_with_keys_pending() {
        let mut recorder = Recorder {
            state: InputState::default(),
            current: None,
            on_update: Box::new(|_| {}),
        };
        let escape = InputEvent::KeyChanged {
            key_code: codes::ESCAPE,
            is_down: true,
            is_repeat: false,
        };
        assert_eq!(recorder.take(&escape), Some(None));
        recorder.current = Some(Binding::key(codes::F5, Modifiers::NONE));
        assert_eq!(recorder.take(&escape), Some(None));
    }

    #[test]
    fn escape_cancels_only_with_no_modifier_held() {
        let now = Instant::now();
        let mut state = InputState::default();
        assert!(matches!(
            plain_key(codes::ESCAPE, &state, now),
            Some(HotkeyEvent::Escape { .. })
        ));
        assert!(matches!(
            plain_key(codes::RETURN, &state, now),
            Some(HotkeyEvent::Return)
        ));
        state.pressed_modifier_key_codes.insert(codes::OPTION);
        assert!(plain_key(codes::ESCAPE, &state, now).is_none());
    }

    /// Escape starting to be consumed just after a new listener read the flags reaches that
    /// listener, not the one before it.
    #[test]
    fn a_change_while_a_listener_starts_reaches_it() {
        let (old, old_controls) = mpsc::channel();
        take_control(old, || {});
        let (new, new_controls) = mpsc::channel();
        let mut read = None;
        take_control(new, || {
            read = Some(ESCAPE_CONSUMED.load(Ordering::SeqCst));
            set_escape_consumed(true);
        });
        assert_eq!(read, Some(false));
        assert!(matches!(new_controls.try_recv(), Ok(Control::Escape)));
        assert!(old_controls.try_recv().is_err());
        set_escape_consumed(false);
        *CONTROL.lock().unwrap_or_else(PoisonError::into_inner) = None;
    }

    #[test]
    fn presets_are_listened_for() {
        for preset in presets() {
            assert!(can_listen_for(&preset));
            assert!(!blocked(&hold(preset), false).is_empty());
        }
        assert_eq!(blocked(&Config::default(), true).len(), 1);
    }
}
