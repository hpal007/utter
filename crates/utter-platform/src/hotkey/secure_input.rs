//! macOS secure-input fallback. While secure input (a password field, say) has kept key presses
//! from the event tap for 3 s, the keyed shortcuts and Escape (while it cancels something) are
//! registered as Carbon hotkeys, which still fire; they are removed when it ends. A
//! side-specific binding widens to both sides here, and a binding with Fn is not covered.

use std::ffi::c_void;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::sync::{Mutex, Once, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use dispatch2::DispatchQueue;
use utter_core::shortcuts::binding::Modifiers;
use utter_core::shortcuts::secure_input_fallback::{self, Registration};

use super::Control;

/// How often secure input is checked.
const TICK: Duration = Duration::from_secs(1);

/// "UTTR", the signature on every hotkey registered here.
const SIGNATURE: u32 = 0x5554_5452;

type EventRef = *mut c_void;
type EventTargetRef = *mut c_void;
type EventHandlerRef = *mut c_void;
type EventHotKeyRef = *mut c_void;
type EventHandler =
    unsafe extern "C" fn(call: *mut c_void, event: EventRef, user_data: *mut c_void) -> i32;

#[repr(C, packed(2))]
#[derive(Clone, Copy)]
struct EventHotKeyId {
    signature: u32,
    id: u32,
}

#[repr(C, packed(2))]
struct EventTypeSpec {
    event_class: u32,
    event_kind: u32,
}

/// `kEventClassKeyboard` ("keyb"), `kEventHotKeyPressed`, `kEventHotKeyReleased`,
/// `kEventParamDirectObject` ("----"), `typeEventHotKeyID` ("hkid"), `eventNotHandledErr`.
const KEYBOARD_CLASS: u32 = 0x6B65_7962;
const HOT_KEY_PRESSED: u32 = 5;
const HOT_KEY_RELEASED: u32 = 6;
const DIRECT_OBJECT: u32 = 0x2D2D_2D2D;
const TYPE_HOT_KEY_ID: u32 = 0x686B_6964;
const NOT_HANDLED: i32 = -9874;

/// Carbon's `cmdKey`, `shiftKey`, `optionKey`, `controlKey`.
const CARBON_COMMAND: u32 = 1 << 8;
const CARBON_SHIFT: u32 = 1 << 9;
const CARBON_OPTION: u32 = 1 << 11;
const CARBON_CONTROL: u32 = 1 << 12;

// Signatures as in the pinned global-hotkey's `platform_impl/macos/ffi.rs`.
#[link(name = "Carbon", kind = "framework")]
unsafe extern "C" {
    fn GetApplicationEventTarget() -> EventTargetRef;
    fn InstallEventHandler(
        target: EventTargetRef,
        handler: Option<EventHandler>,
        count: std::ffi::c_ulong,
        types: *const EventTypeSpec,
        user_data: *mut c_void,
        out: *mut EventHandlerRef,
    ) -> i32;
    fn GetEventParameter(
        event: EventRef,
        name: u32,
        desired_type: u32,
        actual_type: *mut u32,
        size: std::ffi::c_ulong,
        actual_size: *mut std::ffi::c_ulong,
        data: *mut c_void,
    ) -> i32;
    fn GetEventKind(event: EventRef) -> u32;
    fn RegisterEventHotKey(
        key_code: u32,
        modifiers: u32,
        id: EventHotKeyId,
        target: EventTargetRef,
        options: u32,
        out: *mut EventHotKeyRef,
    ) -> i32;
    fn UnregisterEventHotKey(hot_key: EventHotKeyRef) -> i32;
}

/// A registered hotkey, unregistered on drop.
struct HotKey(EventHotKeyRef);

// SAFETY: a `HotKey` is made and dropped only on the main thread (`apply` runs on the main
// queue); it moves through `REGISTERED`'s mutex but is never used elsewhere.
unsafe impl Send for HotKey {}

impl Drop for HotKey {
    fn drop(&mut self) {
        // SAFETY: the ref came from a successful `RegisterEventHotKey` and is unregistered once.
        unsafe { UnregisterEventHotKey(self.0) };
    }
}

/// A currently registered hotkey.
struct Registered {
    id: u32,
    /// What was asked for, so a later set that still holds it keeps this one.
    registration: Registration,
    /// Pressed and reported here, so its release is reported here too.
    taken: bool,
    _hot_key: HotKey,
}

/// The currently registered hotkeys. Changed only on the main thread.
static REGISTERED: Mutex<Vec<Registered>> = Mutex::new(Vec::new());
/// The hotkey event handler, installed once on the application target.
static HANDLER: Once = Once::new();

/// Watches secure input on its own thread and keeps the hotkeys registered while it is on.
/// Dropping it removes them.
pub(super) struct Watcher {
    wanted: Option<Sender<Vec<Registration>>>,
    thread: Option<JoinHandle<()>>,
}

impl Watcher {
    pub(super) fn start() -> Self {
        let (wanted, receiver) = mpsc::channel::<Vec<Registration>>();
        let thread = thread::Builder::new()
            .name("utter-secure-input".into())
            .spawn(move || {
                let mut wanted = Vec::new();
                let mut on_since: Option<Instant> = None;
                let mut active = false;
                let mut applied: Vec<Registration> = Vec::new();
                loop {
                    match receiver.recv_timeout(TICK) {
                        Ok(next) => wanted = next,
                        Err(RecvTimeoutError::Timeout) => {}
                        Err(RecvTimeoutError::Disconnected) => break,
                    }
                    let now = Instant::now();
                    on_since = if crate::context::secure_input() {
                        Some(on_since.unwrap_or(now))
                    } else {
                        None
                    };
                    let sustained = secure_input_fallback::is_sustained(on_since.map(|s| now - s));
                    if sustained != active {
                        active = sustained;
                        if active {
                            tracing::info!(
                                holder = crate::context::secure_input_holder()
                                    .and_then(|a| a.name)
                                    .as_deref(),
                                "secure input sustained: keyed shortcuts registered as hotkeys"
                            );
                        } else {
                            tracing::info!("secure input ended: hotkeys removed");
                        }
                    }
                    let next = if active { wanted.clone() } else { Vec::new() };
                    if next != applied {
                        applied = next.clone();
                        DispatchQueue::main().exec_async(move || apply(&next));
                    }
                }
                DispatchQueue::main().exec_async(|| apply(&[]));
            })
            .map_err(|error| tracing::warn!(%error, "secure input not watched"))
            .ok();
        Self {
            wanted: Some(wanted),
            thread,
        }
    }

    /// The hotkeys to register while secure input is on.
    pub(super) fn set(&self, wanted: Vec<Registration>) {
        if let Some(sender) = &self.wanted {
            let _ = sender.send(wanted);
        }
    }
}

impl std::fmt::Debug for Watcher {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Watcher").finish_non_exhaustive()
    }
}

impl Drop for Watcher {
    fn drop(&mut self) {
        self.wanted = None;
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// Registers exactly `registrations`, on the main thread. A hotkey in both the old set and the
/// new one stays registered: one held down across the change still reports its release.
fn apply(registrations: &[Registration]) {
    static NEXT_ID: AtomicU32 = AtomicU32::new(1);
    HANDLER.call_once(install_handler);
    let mut registered = REGISTERED.lock().unwrap_or_else(PoisonError::into_inner);
    registered.retain(|r| registrations.contains(&r.registration));
    for registration in registrations {
        if registered.iter().any(|r| r.registration == *registration) {
            continue;
        }
        let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        let mut out: EventHotKeyRef = std::ptr::null_mut();
        // SAFETY: on the main thread; the target is this app's, and `out` is written on success.
        let status = unsafe {
            RegisterEventHotKey(
                u32::from(registration.key_code),
                carbon_modifiers(registration.modifiers),
                EventHotKeyId {
                    signature: SIGNATURE,
                    id,
                },
                GetApplicationEventTarget(),
                0,
                &mut out,
            )
        };
        if status == 0 && !out.is_null() {
            registered.push(Registered {
                id,
                registration: *registration,
                taken: false,
                _hot_key: HotKey(out),
            });
        } else {
            tracing::warn!(
                key_code = registration.key_code,
                status,
                "hotkey not registered"
            );
        }
    }
}

fn install_handler() {
    let types = [
        EventTypeSpec {
            event_class: KEYBOARD_CLASS,
            event_kind: HOT_KEY_PRESSED,
        },
        EventTypeSpec {
            event_class: KEYBOARD_CLASS,
            event_kind: HOT_KEY_RELEASED,
        },
    ];
    let mut handler: EventHandlerRef = std::ptr::null_mut();
    // SAFETY: on the main thread; `types` outlives the call, which copies it; the handler is a
    // plain function kept for the life of the app, so it is never removed.
    let status = unsafe {
        InstallEventHandler(
            GetApplicationEventTarget(),
            Some(on_hot_key),
            types.len() as std::ffi::c_ulong,
            types.as_ptr(),
            std::ptr::null_mut(),
            &mut handler,
        )
    };
    if status != 0 {
        tracing::warn!(status, "hotkey handler not installed");
    }
}

/// Carbon's callback for a registered hotkey going down or up: reports it to the key listener's
/// thread as the tap would have. A press after secure input has ended is left to the tap, which
/// sees the key again, so nothing fires twice; the release of a press taken here is always
/// taken, as the tap never saw that press.
unsafe extern "C" fn on_hot_key(_call: *mut c_void, event: EventRef, _user: *mut c_void) -> i32 {
    let mut id = EventHotKeyId {
        signature: 0,
        id: 0,
    };
    // SAFETY: `event` is the hotkey event Carbon passed in; `id` is the size asked for.
    let status = unsafe {
        GetEventParameter(
            event,
            DIRECT_OBJECT,
            TYPE_HOT_KEY_ID,
            std::ptr::null_mut(),
            std::mem::size_of::<EventHotKeyId>() as std::ffi::c_ulong,
            std::ptr::null_mut(),
            (&raw mut id).cast(),
        )
    };
    let (signature, number) = (id.signature, id.id);
    if status != 0 || signature != SIGNATURE {
        return NOT_HANDLED;
    }
    // SAFETY: as above.
    let pressed = unsafe { GetEventKind(event) } == HOT_KEY_PRESSED;
    let secure = pressed && crate::context::secure_input();
    let mut registered = REGISTERED.lock().unwrap_or_else(PoisonError::into_inner);
    let Some(hot_key) = registered.iter_mut().find(|r| r.id == number) else {
        return NOT_HANDLED;
    };
    let take = if pressed { secure } else { hot_key.taken };
    if !take {
        return NOT_HANDLED;
    }
    hot_key.taken = pressed;
    let role = hot_key.registration.role;
    drop(registered);
    tracing::debug!(?role, pressed, "secure input hotkey");
    super::send(Control::Secure {
        role,
        pressed,
        at: Instant::now(),
    });
    0
}

fn carbon_modifiers(modifiers: Modifiers) -> u32 {
    [
        (Modifiers::COMMAND, CARBON_COMMAND),
        (Modifiers::CONTROL, CARBON_CONTROL),
        (Modifiers::OPTION, CARBON_OPTION),
        (Modifiers::SHIFT, CARBON_SHIFT),
    ]
    .into_iter()
    .filter(|(family, _)| modifiers.contains(*family))
    .fold(0, |bits, (_, carbon)| bits | carbon)
}
