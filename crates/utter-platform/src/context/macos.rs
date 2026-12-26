//! macOS screen context through Accessibility (AX): the app in front, its focused field, the text
//! around the cursor, read-back after a paste, secure input, and call apps' mute controls. AX may
//! be called from any thread; every element carries a 250 ms messaging timeout, set on the app's
//! element and never the system-wide one, so a hung app cannot stall other reads.

use std::ffi::c_void;
use std::path::Path;
use std::ptr::NonNull;
use std::thread;
use std::time::{Duration, Instant};

use block2::RcBlock;
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2_app_kit::{
    NSApplicationActivationOptions, NSApplicationActivationPolicy, NSRunningApplication,
    NSWorkspace, NSWorkspaceApplicationKey, NSWorkspaceDidActivateApplicationNotification,
    NSWorkspaceDidLaunchApplicationNotification,
};
use objc2_core_foundation::{
    CFArray, CFBoolean, CFDictionary, CFEqual, CFGetTypeID, CFIndex, CFNumber, CFRange, CFRetained,
    CFString, CFType, CFTypeID,
};
use objc2_foundation::NSNotification;
use utter_core::context::cursor_window;
use utter_core::meetings::call_apps;
use utter_core::meetings::call_mute::{self, CallMic};
use utter_core::meetings::call_window::{AxNode, AxWindow};

use super::{
    App, Comparison, Editable, FieldKind, FieldNow, FieldText, Frame, FrontWindow, ReadBack, Target,
};

/// Per-call timeout for messaging another app, in seconds.
const MESSAGING_TIMEOUT: f32 = 0.25;
/// Limits on the harvest of on-screen strings for the proper-noun filter.
const MAX_DEPTH: usize = 4;
const MAX_ELEMENTS: usize = 200;
const MAX_HARVESTED_CHARACTERS: usize = 120;
/// How often, and how many times, an Electron app asked for its tree is checked for a focused
/// element.
const WAKE_STEP: Duration = Duration::from_millis(100);
const WAKE_TRIES: u32 = 5;

/// `kAXErrorSuccess`, `kAXValueTypeCGPoint`, `kAXValueTypeCGSize` and `kAXValueTypeCFRange`.
const AX_SUCCESS: i32 = 0;
/// `kAXErrorCannotComplete`: the app is busy or gone, so it did not answer within the timeout.
/// Any other error is an answer: the element has no such attribute, or no value for it.
const AX_CANNOT_COMPLETE: i32 = -25204;
const AX_VALUE_CG_POINT: u32 = 1;
const AX_VALUE_CG_SIZE: u32 = 2;
const AX_VALUE_CF_RANGE: u32 = 4;

/// Roles that take typed text whether or not their value may be written.
const TEXT_ROLES: [&str; 3] = ["AXTextArea", "AXTextField", "AXComboBox"];
const SECURE_ROLE: &str = "AXSecureTextField";
const WEB_AREA_ROLE: &str = "AXWebArea";

#[link(name = "ApplicationServices", kind = "framework")]
unsafe extern "C" {
    fn AXIsProcessTrusted() -> bool;
    fn AXUIElementCreateApplication(pid: i32) -> *const CFType;
    fn AXUIElementSetMessagingTimeout(element: *const CFType, timeout: f32) -> i32;
    fn AXUIElementCopyAttributeValue(
        element: *const CFType,
        attribute: *const CFString,
        value: *mut *const CFType,
    ) -> i32;
    fn AXUIElementCopyMultipleAttributeValues(
        element: *const CFType,
        attributes: *const CFArray,
        options: u32,
        values: *mut *const CFArray,
    ) -> i32;
    fn AXUIElementCopyParameterizedAttributeValue(
        element: *const CFType,
        attribute: *const CFString,
        parameter: *const CFType,
        value: *mut *const CFType,
    ) -> i32;
    fn AXUIElementIsAttributeSettable(
        element: *const CFType,
        attribute: *const CFString,
        settable: *mut u8,
    ) -> i32;
    fn AXUIElementSetAttributeValue(
        element: *const CFType,
        attribute: *const CFString,
        value: *const CFType,
    ) -> i32;
    fn AXUIElementGetTypeID() -> CFTypeID;
    fn AXValueGetTypeID() -> CFTypeID;
    fn AXValueCreate(kind: u32, value: *const c_void) -> *const CFType;
    fn AXValueGetValue(value: *const CFType, kind: u32, out: *mut c_void) -> u8;
}

#[link(name = "Carbon", kind = "framework")]
unsafe extern "C" {
    /// Carbon's `IsSecureEventInputEnabled`; `Boolean` is an unsigned char.
    fn IsSecureEventInputEnabled() -> u8;
}

/// The app did not answer within the messaging timeout, which says nothing about what it has.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Unanswered;

/// The focused element, released on drop, and its selection when it was read: where a paste
/// lands.
#[derive(Debug)]
pub(super) struct Field {
    element: Element,
    selection: Option<CFRange>,
}

/// An `AXUIElementRef`.
#[derive(Debug, Clone)]
struct Element(CFRetained<CFType>);

// SAFETY: an AXUIElementRef is an immutable Core Foundation object; CF retain and release are
// thread-safe, and the AX client calls made on it may come from any thread.
unsafe impl Send for Element {}

/// A value an AX copy function returned under the Create Rule.
fn owned(value: *const CFType) -> Option<CFRetained<CFType>> {
    let value = NonNull::new(value.cast_mut())?;
    // SAFETY: the pointer came from an AX Copy/Create function, so we own one retain, which
    // `CFRetained` releases exactly once.
    Some(unsafe { CFRetained::from_raw(value) })
}

/// `value` as the raw pointer the AX functions take.
fn as_ptr(value: &CFType) -> *const CFType {
    value
}

impl Element {
    /// The application element for `pid`, under the messaging timeout.
    fn application(pid: u32) -> Option<Self> {
        let pid = i32::try_from(pid).ok()?;
        // SAFETY: plain call; the result follows the Create Rule.
        let element = Self(owned(unsafe { AXUIElementCreateApplication(pid) })?);
        element.set_timeout();
        Some(element)
    }

    fn set_timeout(&self) {
        // SAFETY: `self.0` is a live AXUIElementRef.
        unsafe { AXUIElementSetMessagingTimeout(as_ptr(&self.0), MESSAGING_TIMEOUT) };
    }

    /// The value of `attribute`, if the element has one and the app answered.
    fn copy(&self, attribute: &str) -> Option<CFRetained<CFType>> {
        self.ask(attribute).ok().flatten()
    }

    /// The value of `attribute`, `None` when the app answered that there is none.
    fn ask(&self, attribute: &str) -> Result<Option<CFRetained<CFType>>, Unanswered> {
        let name = CFString::from_str(attribute);
        let mut value: *const CFType = std::ptr::null();
        // SAFETY: `self.0` is a live AXUIElementRef, `name` a live CFString, `value` a valid
        // out pointer; on success the value follows the Create Rule.
        let error = unsafe { AXUIElementCopyAttributeValue(as_ptr(&self.0), &*name, &mut value) };
        match error {
            AX_SUCCESS => Ok(owned(value)),
            AX_CANNOT_COMPLETE => Err(Unanswered),
            _ => Ok(None),
        }
    }

    /// The element `attribute` holds, under the messaging timeout.
    fn element(&self, attribute: &str) -> Option<Self> {
        self.ask_element(attribute).ok().flatten()
    }

    /// The element `attribute` holds, under the messaging timeout; `None` when the app answered
    /// that there is none.
    fn ask_element(&self, attribute: &str) -> Result<Option<Self>, Unanswered> {
        let Some(value) = self.ask(attribute)? else {
            return Ok(None);
        };
        // SAFETY: plain call.
        if CFGetTypeID(Some(&value)) != unsafe { AXUIElementGetTypeID() } {
            return Ok(None);
        }
        let child = Self(value);
        child.set_timeout();
        Ok(Some(child))
    }

    fn elements(&self, attribute: &str) -> Vec<Self> {
        let Some(value) = self.copy(attribute) else {
            return Vec::new();
        };
        Self::elements_in(&value)
    }

    /// The elements an array value holds.
    fn elements_in(value: &CFType) -> Vec<Self> {
        let Some(array) = value.downcast_ref::<CFArray>() else {
            return Vec::new();
        };
        // SAFETY: an AX array attribute holds CF objects.
        let array = unsafe { array.cast_unchecked::<CFType>() };
        // SAFETY: plain call.
        let element_type = unsafe { AXUIElementGetTypeID() };
        (0..array.len())
            .filter_map(|index| array.get(index))
            .filter(|child| CFGetTypeID(Some(child)) == element_type)
            .map(|child| {
                let child = Self(child);
                child.set_timeout();
                child
            })
            .collect()
    }

    /// Several attributes in one message, each `None` when the element has no value for it.
    fn many(&self, attributes: &CFArray<CFString>) -> Vec<Option<CFRetained<CFType>>> {
        let mut values: *const CFArray = std::ptr::null();
        // SAFETY: `self.0` is a live AXUIElementRef and `attributes` a live CFArray of
        // CFStrings; `values` is a valid out pointer, set under the Create Rule on success.
        let error = unsafe {
            AXUIElementCopyMultipleAttributeValues(
                as_ptr(&self.0),
                (&raw const *attributes).cast::<CFArray>(),
                0,
                &mut values,
            )
        };
        let count = attributes.len();
        if error != AX_SUCCESS {
            return vec![None; count];
        }
        let Some(values) = NonNull::new(values.cast_mut()) else {
            return vec![None; count];
        };
        // SAFETY: the array came from an AX Copy function, so we own one retain.
        let values: CFRetained<CFArray> = unsafe { CFRetained::from_raw(values) };
        // SAFETY: an AX array of values holds CF objects.
        let values = unsafe { values.cast_unchecked::<CFType>() };
        (0..count).map(|index| values.get(index)).collect()
    }

    fn string(&self, attribute: &str) -> Option<String> {
        self.ask_string(attribute).ok().flatten()
    }

    fn ask_string(&self, attribute: &str) -> Result<Option<String>, Unanswered> {
        let value = self.ask(attribute)?;
        Ok(value.and_then(|v| v.downcast_ref::<CFString>().map(ToString::to_string)))
    }

    fn ask_settable(&self, attribute: &str) -> Result<bool, Unanswered> {
        let name = CFString::from_str(attribute);
        let mut settable = 0u8;
        // SAFETY: live element and name, valid out pointer.
        let error =
            unsafe { AXUIElementIsAttributeSettable(as_ptr(&self.0), &*name, &mut settable) };
        match error {
            AX_CANNOT_COMPLETE => Err(Unanswered),
            _ => Ok(error == AX_SUCCESS && settable != 0),
        }
    }

    /// Sets `attribute` to `value`; true when the app accepted it.
    fn set(&self, attribute: &str, value: &CFType) -> bool {
        let name = CFString::from_str(attribute);
        // SAFETY: live element, name and value; AX copies what it needs.
        unsafe { AXUIElementSetAttributeValue(as_ptr(&self.0), &*name, value) == AX_SUCCESS }
    }

    fn range(&self, attribute: &str) -> Option<CFRange> {
        let value = self.copy(attribute)?;
        // SAFETY: plain call.
        if CFGetTypeID(Some(&value)) != unsafe { AXValueGetTypeID() } {
            return None;
        }
        let mut range = CFRange {
            location: 0,
            length: 0,
        };
        // SAFETY: `value` is an AXValue; `range` is a CFRange the call fills when the value
        // holds one.
        let ok = unsafe {
            AXValueGetValue(
                as_ptr(&value),
                AX_VALUE_CF_RANGE,
                (&raw mut range).cast::<c_void>(),
            )
        };
        (ok != 0).then_some(range)
    }

    /// The text at a UTF-16 range, asked for by range, else sliced from the whole value.
    fn string_for_range(&self, location: CFIndex, length: CFIndex) -> Option<String> {
        let range = CFRange { location, length };
        // SAFETY: `range` is a CFRange, the type named; the result follows the Create Rule.
        let parameter =
            owned(unsafe { AXValueCreate(AX_VALUE_CF_RANGE, (&raw const range).cast::<c_void>()) });
        if let Some(parameter) = parameter {
            let name = CFString::from_str("AXStringForRange");
            let mut value: *const CFType = std::ptr::null();
            // SAFETY: live element, name and parameter; valid out pointer; Create Rule.
            let error = unsafe {
                AXUIElementCopyParameterizedAttributeValue(
                    as_ptr(&self.0),
                    &*name,
                    as_ptr(&parameter),
                    &mut value,
                )
            };
            if error == AX_SUCCESS
                && let Some(text) = owned(value)
                && let Some(text) = text.downcast_ref::<CFString>()
            {
                return Some(text.to_string());
            }
        }
        let whole: Vec<u16> = self.string("AXValue")?.encode_utf16().collect();
        let start = usize::try_from(location).ok()?;
        let end = start.checked_add(usize::try_from(length).ok()?)?;
        (end <= whole.len()).then(|| String::from_utf16_lossy(&whole[start..end]))
    }

    /// Two `f64`s an AXValue of `kind` holds: a `CGPoint` or a `CGSize`.
    fn pair(&self, attribute: &str, kind: u32) -> Option<(f64, f64)> {
        let value = self.copy(attribute)?;
        // SAFETY: plain call.
        if CFGetTypeID(Some(&value)) != unsafe { AXValueGetTypeID() } {
            return None;
        }
        let mut pair = [0.0f64; 2];
        // SAFETY: `value` is an AXValue; a `CGPoint` and a `CGSize` are each two `f64`s, which
        // `pair` holds, filled when the value is of `kind`.
        let ok =
            unsafe { AXValueGetValue(as_ptr(&value), kind, pair.as_mut_ptr().cast::<c_void>()) };
        (ok != 0).then_some((pair[0], pair[1]))
    }

    fn number(&self, attribute: &str) -> Option<isize> {
        self.copy(attribute)?.downcast_ref::<CFNumber>()?.as_isize()
    }

    /// Whether both refer to the same UI element.
    fn same(&self, other: &Self) -> bool {
        CFEqual(Some(&self.0), Some(&other.0))
    }
}

fn trusted() -> bool {
    // SAFETY: no arguments; reads this process's TCC state.
    unsafe { AXIsProcessTrusted() }
}

fn app_of(running: &NSRunningApplication) -> App {
    App {
        id: running.bundleIdentifier().map(|s| s.to_string()),
        name: running.localizedName().map(|s| s.to_string()),
        pid: u32::try_from(running.processIdentifier()).unwrap_or(0),
    }
}

/// Whether the app's bundle carries the Electron framework.
fn is_electron(running: &NSRunningApplication) -> bool {
    let Some(path) = running.bundleURL().and_then(|url| url.path()) else {
        return false;
    };
    Path::new(&path.to_string())
        .join("Contents/Frameworks/Electron Framework.framework")
        .exists()
}

/// The app's icon in its own colours: the one its bundle carries, since the system's
/// (`iconForFile`) follows the Mac's icon style, gray under Clear or Tinted; the system's for
/// an app whose bundle names none.
pub(super) fn app_icon_png(id: &str, side: u32) -> Option<Vec<u8>> {
    use objc2::AllocAnyThread;
    use objc2_app_kit::{NSBitmapImageFileType, NSBitmapImageRep, NSBundleImageExtension};
    use objc2_foundation::{NSBundle, NSDictionary, NSPoint, NSRect, NSSize, NSString};

    let workspace = NSWorkspace::sharedWorkspace();
    let url = workspace.URLForApplicationWithBundleIdentifier(&NSString::from_str(id))?;
    let path = url.path()?;
    let own = NSBundle::bundleWithURL(&url).and_then(|bundle| {
        ["CFBundleIconName", "CFBundleIconFile"]
            .iter()
            .find_map(|key| {
                let name = bundle.objectForInfoDictionaryKey(&NSString::from_str(key))?;
                let name = name.downcast::<NSString>().ok()?;
                bundle.imageForResource(&name)
            })
    });
    let image = own.unwrap_or_else(|| workspace.iconForFile(&path));
    let side = f64::from(side);
    let mut rect = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(side, side));
    // SAFETY: `rect` is a valid rectangle for the call's duration; no context and no hints.
    let pixels = unsafe { image.CGImageForProposedRect_context_hints(&raw mut rect, None, None) }?;
    let bitmap = NSBitmapImageRep::initWithCGImage(NSBitmapImageRep::alloc(), &pixels);
    // SAFETY: an empty properties dictionary has the right key and value types.
    let png = unsafe {
        bitmap.representationUsingType_properties(NSBitmapImageFileType::PNG, &NSDictionary::new())
    }?;
    Some(png.to_vec())
}

pub(super) fn app_name(id: &str) -> Option<String> {
    use objc2_foundation::NSString;
    let url = NSWorkspace::sharedWorkspace()
        .URLForApplicationWithBundleIdentifier(&NSString::from_str(id))?;
    let path = url.path()?.to_string();
    Path::new(&path)
        .file_stem()
        .map(|n| n.to_string_lossy().into_owned())
}

/// The app in front. After a click on Utter's overlay, `frontmostApplication` names Utter even
/// though the other app keeps its window in front, so the owner of the frontmost window is used
/// instead.
fn front_running() -> Option<Retained<NSRunningApplication>> {
    let running = NSWorkspace::sharedWorkspace().frontmostApplication()?;
    let own = isize::try_from(std::process::id()).ok()?;
    if running.processIdentifier() as isize != own {
        return Some(running);
    }
    front_window_owner(own)
        .and_then(NSRunningApplication::runningApplicationWithProcessIdentifier)
        .or(Some(running))
}

/// The owner of the frontmost window of the normal level on screen that is not `own`'s, as the
/// window server orders them.
fn front_window_owner(own: isize) -> Option<i32> {
    use objc2_core_foundation::CFDictionary;
    use objc2_core_graphics::{
        CGWindowListCopyWindowInfo, CGWindowListOption, kCGNullWindowID, kCGWindowLayer,
        kCGWindowOwnerPID,
    };
    let options =
        CGWindowListOption::OptionOnScreenOnly | CGWindowListOption::ExcludeDesktopElements;
    let windows = CGWindowListCopyWindowInfo(options, kCGNullWindowID)?;
    // SAFETY: the keys are CFStrings the framework defines for the life of the process.
    let (layer_key, owner_key) = unsafe { (kCGWindowLayer, kCGWindowOwnerPID) };
    (0..windows.count()).find_map(|index| {
        // SAFETY: `index` is within the array, whose values are window dictionaries that live
        // as long as it does.
        let window = unsafe { &*windows.value_at_index(index).cast::<CFDictionary>() };
        let number = |key: &CFString| {
            // SAFETY: `key` is a live CFString; a value found lives as long as the dictionary.
            let value = unsafe { window.value((key as *const CFString).cast()) };
            // SAFETY: a value in the dictionary is a CF object or null.
            unsafe { value.cast::<CFType>().as_ref() }?
                .downcast_ref::<CFNumber>()?
                .as_isize()
        };
        let pid = number(owner_key)?;
        (number(layer_key)? == 0 && pid != own)
            .then(|| i32::try_from(pid).ok())
            .flatten()
    })
}

/// Gives the keyboard back to the app whose window is in front when a click on Utter's overlay
/// left it with Utter: the panel never activates Utter, but the click takes the keyboard.
pub(super) fn return_keyboard() {
    let Some(running) = NSWorkspace::sharedWorkspace().frontmostApplication() else {
        return;
    };
    let Ok(own) = isize::try_from(std::process::id()) else {
        return;
    };
    if running.processIdentifier() as isize != own {
        return;
    }
    if let Some(front) = front_window_owner(own)
        .and_then(NSRunningApplication::runningApplicationWithProcessIdentifier)
    {
        front.activateWithOptions(NSApplicationActivationOptions::empty());
    }
}

pub(super) fn front_app() -> Option<App> {
    let running = front_running()?;
    Some(app_of(&running))
}

pub(super) fn front_window() -> Option<FrontWindow> {
    if !trusted() {
        return None;
    }
    let running = front_running()?;
    let pid = u32::try_from(running.processIdentifier()).ok()?;
    let window = Element::application(pid)?.element("AXFocusedWindow")?;
    let origin = window.pair("AXPosition", AX_VALUE_CG_POINT);
    let size = window.pair("AXSize", AX_VALUE_CG_SIZE);
    let frame = match (origin, size) {
        (Some((x, y)), Some((width, height))) if width > 0.0 && height > 0.0 => Some(Frame {
            x,
            y,
            width,
            height,
        }),
        _ => None,
    };
    let title = window.string("AXTitle").filter(|t| !t.trim().is_empty());
    Some(FrontWindow { frame, title })
}

/// Browser processes already asked for their accessibility tree.
static ASKED_FOR_TREE: std::sync::Mutex<std::collections::BTreeSet<i32>> =
    std::sync::Mutex::new(std::collections::BTreeSet::new());

pub(super) fn browser_windows(id: &str) -> Vec<super::BrowserWindow> {
    if !trusted() {
        return Vec::new();
    }
    let mut found = Vec::new();
    for running in NSWorkspace::sharedWorkspace().runningApplications().iter() {
        if running.isTerminated()
            || running
                .bundleIdentifier()
                .is_none_or(|bundle| bundle.to_string() != id)
        {
            continue;
        }
        let pid = running.processIdentifier();
        let Some(application) = u32::try_from(pid).ok().and_then(Element::application) else {
            continue;
        };
        let mut asked = ASKED_FOR_TREE
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if !asked.contains(&pid) && application.set("AXManualAccessibility", CFBoolean::new(true)) {
            asked.insert(pid);
        }
        drop(asked);
        // Its windows, or its focused and main windows when `AXWindows` is empty.
        let mut windows = application.elements("AXWindows");
        if windows.is_empty() {
            windows = ["AXFocusedWindow", "AXMainWindow"]
                .into_iter()
                .filter_map(|attribute| application.element(attribute))
                .collect();
        }
        found.extend(windows.into_iter().map(|window| super::BrowserWindow {
            address: window.string("AXDocument"),
            title: window.string("AXTitle"),
        }));
    }
    found
}

pub(super) fn running_apps() -> Vec<App> {
    NSWorkspace::sharedWorkspace()
        .runningApplications()
        .iter()
        .filter(|app| app.activationPolicy() == NSApplicationActivationPolicy::Regular)
        .map(|app| app_of(&app))
        .collect()
}

pub(super) fn read_around_cursor(
    app: &App,
    bound: usize,
    harvest: bool,
    budget: Duration,
) -> FieldText {
    let deadline = Instant::now() + budget;
    let none = FieldText {
        how: "none",
        ..FieldText::default()
    };
    if !trusted() {
        return none;
    }
    let Some(application) = Element::application(app.pid) else {
        return none;
    };
    let focused = match application.ask_element("AXFocusedUIElement") {
        Ok(Some(focused)) => focused,
        Ok(None) => {
            return FieldText {
                secure: Some(false),
                ..none
            };
        }
        Err(Unanswered) => {
            return FieldText {
                secure: Some(secure_input()),
                how: "no answer",
                ..FieldText::default()
            };
        }
    };
    if is_secure(&focused) {
        return FieldText {
            secure: Some(true),
            found: true,
            editable: true,
            how: "secure",
            ..FieldText::default()
        };
    }
    let editable = editable(&focused, is_electron_pid(app.pid)).0 == Editable::Yes;
    let (before, after, how) = surrounding_text(&focused, bound);
    let selected = focused.string("AXSelectedText").unwrap_or_default();
    let harvested = if harvest && Instant::now() < deadline {
        harvest_strings(&application, deadline)
    } else {
        Vec::new()
    };
    FieldText {
        before,
        selected,
        after,
        harvested,
        secure: Some(false),
        found: true,
        editable,
        how,
    }
}

/// How long after an Electron app's launch it is asked again, once its window exists.
const ASK_AGAIN_AFTER_LAUNCH: Duration = Duration::from_secs(4);

/// Asks every Electron app for its accessibility tree as it launches (and again 4 s later), each
/// time it becomes the active app, and those running now, so its focused field is readable by
/// the time a dictation starts. Once per process; the asking runs on a `utter-electron` thread
/// under the messaging timeout.
pub(super) fn watch_electron_apps() {
    static STARTED: std::sync::Once = std::sync::Once::new();
    STARTED.call_once(|| {
        let (sender, receiver) = std::sync::mpsc::channel::<(i32, bool)>();
        let started = thread::Builder::new()
            .name("utter-electron".into())
            .spawn(move || ask_electron_apps(&receiver));
        if let Err(error) = started {
            tracing::warn!(%error, "Electron apps are not watched");
            return;
        }
        let center = NSWorkspace::sharedWorkspace().notificationCenter();
        // SAFETY: AppKit's own notification names, read once.
        let names = unsafe {
            [
                (NSWorkspaceDidLaunchApplicationNotification, true),
                (NSWorkspaceDidActivateApplicationNotification, false),
            ]
        };
        for (name, launched) in names {
            let sender = sender.clone();
            let block = RcBlock::new(move |note: NonNull<NSNotification>| {
                // SAFETY: the notification is live for the block's call.
                let note = unsafe { note.as_ref() };
                // SAFETY: AppKit's own key.
                let key: &AnyObject = unsafe { NSWorkspaceApplicationKey };
                let pid = note
                    .userInfo()
                    .and_then(|info| info.objectForKey(key))
                    .and_then(|app| app.downcast::<NSRunningApplication>().ok())
                    .map(|app| app.processIdentifier());
                if let Some(pid) = pid {
                    let _ = sender.send((pid, launched));
                }
            });
            // SAFETY: an AppKit notification name, no object and no queue (the block runs where
            // AppKit posts it), and a block that only sends on a channel.
            let observer = unsafe {
                center.addObserverForName_object_queue_usingBlock(Some(name), None, None, &block)
            };
            // Kept for the app's life.
            std::mem::forget(observer);
        }
        let own = i32::try_from(std::process::id()).unwrap_or(0);
        let front = front_running().map(|running| running.processIdentifier());
        let mut running: Vec<i32> = NSWorkspace::sharedWorkspace()
            .runningApplications()
            .iter()
            .filter(|app| app.activationPolicy() == NSApplicationActivationPolicy::Regular)
            .map(|app| app.processIdentifier())
            .filter(|pid| *pid != own)
            .collect();
        running.sort_by_key(|pid| Some(*pid) != front);
        for pid in running {
            let _ = sender.send((pid, false));
        }
    });
}

/// The `utter-electron` thread: asks each Electron app named on `receiver`, and a launched one
/// again after `ASK_AGAIN_AFTER_LAUNCH`.
fn ask_electron_apps(receiver: &std::sync::mpsc::Receiver<(i32, bool)>) {
    let mut again: Vec<(Instant, i32)> = Vec::new();
    loop {
        let wait = again
            .iter()
            .map(|(due, _)| due.saturating_duration_since(Instant::now()))
            .min()
            .unwrap_or(Duration::from_secs(3600));
        match receiver.recv_timeout(wait) {
            Ok((pid, launched)) => {
                if ask_for_tree(pid) && launched {
                    again.push((Instant::now() + ASK_AGAIN_AFTER_LAUNCH, pid));
                }
            }
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => return,
        }
        let now = Instant::now();
        again.retain(|(due, pid)| {
            if *due > now {
                return true;
            }
            ask_for_tree(*pid);
            false
        });
    }
}

/// Sets `AXManualAccessibility` on `pid` when it is an Electron app; returns whether it is one.
fn ask_for_tree(pid: i32) -> bool {
    let Some(running) = NSRunningApplication::runningApplicationWithProcessIdentifier(pid) else {
        return false;
    };
    if !is_electron(&running) {
        return false;
    }
    if let Some(application) = u32::try_from(pid).ok().and_then(Element::application) {
        let answered = application.set("AXManualAccessibility", CFBoolean::new(true));
        tracing::info!(
            app = running.bundleIdentifier().map(|s| s.to_string()).as_deref(),
            answered,
            "asked an Electron app for its accessibility tree"
        );
    }
    true
}

fn is_electron_pid(pid: u32) -> bool {
    let Ok(pid) = i32::try_from(pid) else {
        return false;
    };
    NSRunningApplication::runningApplicationWithProcessIdentifier(pid)
        .is_some_and(|running| is_electron(&running))
}

/// Whether `element` is a password field. When the app does not say, secure input does: a
/// password field turns it on, and the system answers for it, not the app.
fn is_secure(element: &Element) -> bool {
    says_secure(element.ask_string("AXRole"), || {
        element.ask_string("AXSubrole")
    })
    .unwrap_or_else(|Unanswered| secure_input())
}

/// Whether an element's role or subrole is a password field's, once the app answered for both.
fn says_secure(
    role: Result<Option<String>, Unanswered>,
    subrole: impl FnOnce() -> Result<Option<String>, Unanswered>,
) -> Result<bool, Unanswered> {
    if role?.as_deref() == Some(SECURE_ROLE) {
        return Ok(true);
    }
    Ok(subrole()?.as_deref() == Some(SECURE_ROLE))
}

/// The rule for an app that did not answer: the paste goes ahead.
const NO_ANSWER: &str = "no answer";

/// Whether typed text lands in `element`, and why.
fn editable(element: &Element, electron: bool) -> (Editable, &'static str) {
    let settable = element.ask_settable("AXValue");
    takes_typing(settable, || element.ask_string("AXRole"), electron)
}

/// Whether typed text lands in an element whose value is `settable` or not and has `role`, and
/// why: not only when the app said so, so a slow one is not taken for one without a field.
fn takes_typing(
    settable: Result<bool, Unanswered>,
    role: impl FnOnce() -> Result<Option<String>, Unanswered>,
    electron: bool,
) -> (Editable, &'static str) {
    if settable == Ok(true) {
        return (Editable::Yes, "settable value");
    }
    match role() {
        Ok(Some(role)) if TEXT_ROLES.contains(&role.as_str()) => (Editable::Yes, "text role"),
        Ok(Some(role)) if electron && role == WEB_AREA_ROLE => (Editable::Yes, "Electron web area"),
        Ok(_) if settable.is_ok() => (Editable::No, "not a text role"),
        _ => (Editable::Unknown, NO_ANSWER),
    }
}

/// Whether typed text lands in an app with no focused element read, and why. `answered` is
/// whether the app said it has none; `asked` is whether an Electron app accepted the request for
/// its tree, `None` for any other app. An Electron app still without one did not show its tree,
/// so it is unknown, as without Accessibility, and the paste goes ahead.
fn unfocused(answered: bool, asked: Option<bool>) -> (Editable, &'static str) {
    match asked {
        _ if !answered => (Editable::Unknown, NO_ANSWER),
        Some(false) => (Editable::Unknown, "Electron app refused its tree"),
        Some(true) => (Editable::Unknown, "Electron app showed no focused element"),
        None => (Editable::No, "no focused element"),
    }
}

/// The text either side of the selection: by range, or from the whole value when that holds
/// more.
fn surrounding_text(element: &Element, bound: usize) -> (String, String, &'static str) {
    let Some(range) = element.range("AXSelectedTextRange") else {
        return (String::new(), String::new(), "no selection");
    };
    let reach = CFIndex::try_from(bound).unwrap_or(0);
    let before_start = (range.location - reach).max(0);
    let before_length = range.location - before_start;
    let before = if before_length > 0 {
        element
            .string_for_range(before_start, before_length)
            .unwrap_or_default()
    } else {
        String::new()
    };
    let after = element
        .string_for_range(range.location + range.length, reach)
        .unwrap_or_default();
    let ranged = before.chars().count() + after.chars().count();
    if ranged >= bound {
        return (before, after, "range");
    }
    let Some(whole) = element.string("AXValue").filter(|v| !v.is_empty()) else {
        return (before, after, "range");
    };
    let (value_before, value_after) = cursor_window::around(
        &whole,
        range.location as i64,
        range.length as i64,
        reach as i64,
    );
    if value_before.chars().count() + value_after.chars().count() > ranged {
        (value_before, value_after, "value")
    } else {
        (before, after, "range")
    }
}

/// Titles, descriptions and short values of the focused window's elements, up to depth 4 and
/// 200 elements, within the deadline.
fn harvest_strings(application: &Element, deadline: Instant) -> Vec<String> {
    let Some(window) = application.element("AXFocusedWindow") else {
        return Vec::new();
    };
    let mut found = Vec::new();
    let mut visited = 0;
    let mut stack = vec![(window, 0usize)];
    while let Some((element, depth)) = stack.pop() {
        if visited >= MAX_ELEMENTS || Instant::now() >= deadline {
            break;
        }
        visited += 1;
        for attribute in ["AXTitle", "AXDescription", "AXValue"] {
            if let Some(text) = element.string(attribute)
                && text.chars().count() <= MAX_HARVESTED_CHARACTERS
            {
                found.push(text);
            }
        }
        if depth < MAX_DEPTH {
            let children = element.elements("AXChildren");
            stack.extend(children.into_iter().rev().map(|child| (child, depth + 1)));
        }
    }
    found
}

pub(super) fn target(own_pid: u32, wake: bool) -> Option<Target> {
    let running = front_running()?;
    let app = app_of(&running);
    if app.pid == own_pid || !trusted() {
        return Some(Target {
            app,
            editable: Editable::Unknown,
            kind: FieldKind {
                why: "not read",
                ..FieldKind::default()
            },
            secure: Some(false),
            answered: true,
            field: None,
        });
    }
    let electron = is_electron(&running);
    let application = Element::application(app.pid)?;
    let mut focused = application.ask_element("AXFocusedUIElement");
    let mut asked = None;
    if !matches!(focused, Ok(Some(_))) && electron {
        asked = Some(application.set("AXManualAccessibility", CFBoolean::new(true)));
        if wake {
            for _ in 0..WAKE_TRIES {
                thread::sleep(WAKE_STEP);
                focused = application.ask_element("AXFocusedUIElement");
                if matches!(focused, Ok(Some(_))) {
                    break;
                }
            }
        }
    }
    let focused = match focused {
        Ok(Some(focused)) => focused,
        nothing => {
            let answered = nothing.is_ok();
            let (editable, why) = unfocused(answered, asked);
            return Some(Target {
                app,
                editable,
                kind: FieldKind {
                    why,
                    ..FieldKind::default()
                },
                secure: Some(!answered && secure_input()),
                answered,
                field: None,
            });
        }
    };
    let (editable, why) = editable(&focused, electron);
    let role = focused.string("AXRole").unwrap_or_default();
    Some(Target {
        app,
        editable,
        kind: FieldKind {
            role,
            framework: None,
            why,
        },
        secure: Some(is_secure(&focused)),
        answered: why != NO_ANSWER,
        field: Some(Field {
            selection: focused.range("AXSelectedTextRange"),
            element: focused,
        }),
    })
}

pub(super) fn compare(before: &Target, now: &Target) -> Comparison {
    let (window_same, field_same) = match (&before.field, &now.field) {
        (Some(a), Some(b)) => {
            let (a, b) = (&a.element, &b.element);
            let window_same = match (a.element("AXWindow"), b.element("AXWindow")) {
                (Some(x), Some(y)) => x.same(&y),
                // A window not read is not one seen to change.
                _ => true,
            };
            (window_same, a.same(b))
        }
        _ => (true, true),
    };
    Comparison {
        app_same: before.app.pid == now.app.pid && before.app.id == now.app.id,
        window_same,
        field_same,
    }
}

pub(super) fn read_back(target: &Target, written: &str) -> ReadBack {
    let Some(field) = &target.field else {
        return ReadBack {
            how: "no field",
            ..ReadBack::default()
        };
    };
    let length = CFIndex::try_from(written.encode_utf16().count()).unwrap_or(0);
    let at_range = field
        .selection
        .and_then(|range| field.element.string_for_range(range.location, length));
    let ranged_text = at_range
        .as_deref()
        .is_some_and(|text| !text.trim().is_empty());
    let whole_value = if ranged_text {
        None
    } else {
        field.element.string("AXValue")
    };
    ReadBack {
        at_range,
        whole_value,
        how: if ranged_text { "range" } else { "value" },
    }
}

pub(super) fn read_field(target: &Target, bound: usize) -> FieldNow {
    let Some(field) = &target.field else {
        return FieldNow {
            how: "no field",
            ..FieldNow::default()
        };
    };
    let element = &field.element;
    let focused = Element::application(target.app.pid)
        .and_then(|application| application.element("AXFocusedUIElement"))
        .map(|now| now.same(element));
    if is_secure(element) {
        return FieldNow {
            held: true,
            focused,
            secure: true,
            how: "secure",
            ..FieldNow::default()
        };
    }
    let (before, after, how) = surrounding_text(element, bound);
    let selected = element.string("AXSelectedText").unwrap_or_default();
    let limit = isize::try_from(bound * 2).unwrap_or(isize::MAX);
    let characters = element.number("AXNumberOfCharacters");
    // A field that gives neither its caret nor its length did not answer.
    let answered = how != "no selection" || characters.is_some();
    let tail = characters
        .filter(|&total| total > 0)
        .and_then(|total| {
            let length = limit.min(total);
            element.string_for_range(total - length, length)
        })
        .unwrap_or_default();
    FieldNow {
        held: true,
        focused,
        secure: false,
        answered,
        around: before + &selected + &after,
        tail,
        how,
    }
}

pub(super) fn secure_input() -> bool {
    // SAFETY: no arguments; reads the session's secure input state.
    unsafe { IsSecureEventInputEnabled() != 0 }
}

#[link(name = "IOKit", kind = "framework")]
unsafe extern "C" {
    fn IORegistryGetRootEntry(main_port: u32) -> u32;
    fn IORegistryEntryCreateCFProperty(
        entry: u32,
        key: *const CFString,
        allocator: *const c_void,
        options: u32,
    ) -> *const CFType;
    fn IOObjectRelease(object: u32) -> i32;
}

/// An IOKit object handle, released on drop.
struct IoObject(u32);

impl Drop for IoObject {
    fn drop(&mut self) {
        // SAFETY: the handle came from an IOKit Get call that gave us one reference.
        unsafe { IOObjectRelease(self.0) };
    }
}

/// The app holding secure input, best effort: `kCGSSessionSecureInputPID` in the console
/// session's entry of `IOConsoleUsers` on the registry's root, present only while secure input
/// is on (`IOHIDSystem` has no such property on macOS 27). The pid may be stale or a parent's,
/// so it only names the holder.
pub(super) fn secure_input_holder() -> Option<App> {
    // SAFETY: 0 is `kIOMainPortDefault`; the root entry is ours to release.
    let root = IoObject(unsafe { IORegistryGetRootEntry(0) });
    if root.0 == 0 {
        return None;
    }
    let key = CFString::from_str("IOConsoleUsers");
    // SAFETY: a live registry entry and a CFString key; the property is returned under the
    // Create Rule and owned by `owned`.
    let users =
        owned(unsafe { IORegistryEntryCreateCFProperty(root.0, &*key, std::ptr::null(), 0) })?;
    let users = users.downcast_ref::<CFArray>()?;
    // SAFETY: `IOConsoleUsers` is an array of dictionaries, which are CF objects.
    let users = unsafe { users.cast_unchecked::<CFType>() };
    let pid_key = CFString::from_str("kCGSSessionSecureInputPID");
    let console_key = CFString::from_str("kCGSSessionOnConsoleKey");
    let mut pid = None;
    for user in (0..users.len()).filter_map(|index| users.get(index)) {
        let Some(user) = user.downcast_ref::<CFDictionary>() else {
            continue;
        };
        let value = |key: &CFString| {
            // SAFETY: a CF dictionary keyed by CFStrings; the value is borrowed from `user`,
            // which outlives it.
            unsafe {
                user.value((key as *const CFString).cast())
                    .cast::<CFType>()
                    .as_ref()
            }
        };
        let Some(found) = value(&pid_key)
            .and_then(|v| v.downcast_ref::<CFNumber>())
            .and_then(CFNumber::as_i32)
        else {
            continue;
        };
        let on_console = value(&console_key)
            .and_then(|v| v.downcast_ref::<CFBoolean>())
            .is_some_and(CFBoolean::as_bool);
        if on_console || pid.is_none() {
            pid = Some(found);
        }
    }
    let pid = pid?;
    let running = NSRunningApplication::runningApplicationWithProcessIdentifier(pid);
    Some(match running {
        Some(running) => app_of(&running),
        None => App {
            id: None,
            name: None,
            pid: u32::try_from(pid).ok()?,
        },
    })
}

/// How many elements a search for a call's mute control looks at, and for how long.
const MUTE_SEARCH_ELEMENTS: usize = 8_000;
const MUTE_SEARCH_BUDGET: Duration = Duration::from_millis(1_500);
/// How soon a search that found nothing runs again.
const MUTE_SEARCH_AGAIN: Duration = Duration::from_secs(2);
/// What a search reads of each element, in one message.
const MUTE_ATTRIBUTES: [&str; 8] = [
    "AXRole",
    "AXSubrole",
    "AXTitle",
    "AXDescription",
    "AXHelp",
    "AXValue",
    "AXMenuItemMarkChar",
    "AXChildren",
];
/// Roles that are never a control.
const NOT_CONTROLS: [&str; 4] = ["AXStaticText", "AXHeading", "AXImage", "AXLink"];
/// Words on the controls kept for the log when none is the mute control.
const MUTE_SEEN: usize = 12;

/// The attributes of one element that a mute-control search reads.
struct ElementAttributes {
    role: Option<String>,
    subrole: Option<String>,
    labels: [Option<String>; 3],
    value: Option<isize>,
    mark: Option<String>,
    children: Vec<Element>,
}

impl ElementAttributes {
    fn of(element: &Element, names: &CFArray<CFString>) -> Self {
        let values = element.many(names);
        let text = |index: usize| {
            values[index]
                .as_ref()
                .and_then(|v| v.downcast_ref::<CFString>().map(ToString::to_string))
                .filter(|t| !t.is_empty())
        };
        Self {
            role: text(0),
            subrole: text(1),
            labels: [text(2), text(3), text(4)],
            value: values[5]
                .as_ref()
                .and_then(|v| v.downcast_ref::<CFNumber>()?.as_isize()),
            mark: text(6),
            children: values[7]
                .as_ref()
                .map(|v| Element::elements_in(v))
                .unwrap_or_default(),
        }
    }

    /// A switch's state: on or off for a check box or toggle; on for a ticked menu item.
    fn on(&self) -> Option<bool> {
        let is = |name: &str| {
            self.role.as_deref() == Some(name) || self.subrole.as_deref() == Some(name)
        };
        if is("AXMenuItem") {
            return self.mark.is_some().then_some(true);
        }
        (is("AXCheckBox") || is("AXToggle") || is("AXSwitch")).then(|| self.value.unwrap_or(0) != 0)
    }

    /// The element for the log: its role, its words and its state.
    fn describe(&self, mic: CallMic) -> String {
        let role = match (&self.role, &self.subrole) {
            (Some(role), Some(subrole)) => format!("{role}/{subrole}"),
            (Some(role), None) => role.clone(),
            (None, _) => "?".to_owned(),
        };
        let words: Vec<String> = self
            .labels
            .iter()
            .flatten()
            .map(|l| call_mute::words(l))
            .collect();
        let state = self.on().map_or(String::new(), |on| format!(" on={on}"));
        format!("{role} {words:?}{state} says {mic:?}")
    }

    /// The microphone state this element shows, if it is a mute control.
    fn says(&self) -> Option<CallMic> {
        if self
            .role
            .as_deref()
            .is_some_and(|role| NOT_CONTROLS.contains(&role))
        {
            return None;
        }
        let on = self.on();
        self.labels
            .iter()
            .flatten()
            .find_map(|label| call_mute::from_control(label, on))
    }
}

/// Reads a call app's mute control, found by a search of its menus and windows and then read on
/// its own.
#[derive(Debug)]
pub(super) struct CallMicReader {
    id: String,
    controls: Vec<Element>,
    searched_at: Option<Instant>,
    asked: std::collections::BTreeSet<i32>,
    /// Whether a search found a mute control in the call's window, not only in its menus.
    window_control_seen: bool,
}

impl CallMicReader {
    pub(super) fn new(id: &str) -> Self {
        Self {
            id: id.to_owned(),
            controls: Vec::new(),
            searched_at: None,
            asked: std::collections::BTreeSet::new(),
            window_control_seen: false,
        }
    }

    /// Reads the known mute controls, or searches again (at most every 2 s) when they no longer
    /// agree or none is known.
    pub(super) fn read(&mut self) -> super::CallMicRead {
        if !trusted() {
            return super::CallMicRead::default();
        }
        if !self.controls.is_empty() {
            let names = attribute_names();
            let said: Option<Vec<CallMic>> = self
                .controls
                .iter()
                .map(|control| ElementAttributes::of(control, &names).says())
                .collect();
            if let Some(mic) = said.and_then(call_mute::agreed) {
                return super::CallMicRead {
                    mic: Some(mic),
                    ..super::CallMicRead::default()
                };
            }
            self.controls.clear();
        }
        if self
            .searched_at
            .is_some_and(|at| at.elapsed() < MUTE_SEARCH_AGAIN)
        {
            return super::CallMicRead::default();
        }
        self.searched_at = Some(Instant::now());
        self.search()
    }

    /// Looks through the app's menus and windows, and those of its helpers, for the controls that
    /// say whether the microphone is muted.
    fn search(&mut self) -> super::CallMicRead {
        let started = Instant::now();
        let names = attribute_names();
        let browser = call_apps::is_browser(&self.id);
        let helper_prefix = format!("{}.", self.id);
        let mut queue = std::collections::VecDeque::new();
        for running in NSWorkspace::sharedWorkspace().runningApplications().iter() {
            let Some(bundle) = running.bundleIdentifier().map(|b| b.to_string()) else {
                continue;
            };
            let helper = bundle.starts_with(&helper_prefix);
            if running.isTerminated() || (bundle != self.id && !helper) {
                continue;
            }
            let pid = running.processIdentifier();
            let Some(application) = u32::try_from(pid).ok().and_then(Element::application) else {
                continue;
            };
            if self.asked.insert(pid) {
                // Chromium and Electron build their tree for an assistive app only when asked;
                // a helper that draws an app's web pages has no windows of its own to disturb.
                let manual = application.set("AXManualAccessibility", CFBoolean::new(true));
                let enhanced =
                    helper && application.set("AXEnhancedUserInterface", CFBoolean::new(true));
                tracing::info!(app = %bundle, manual, enhanced, "asked a call app for its tree");
            }
            if !browser && !helper {
                queue.extend(application.element("AXMenuBar"));
            }
            let mut windows = application.elements("AXWindows");
            if windows.is_empty() {
                windows = ["AXFocusedWindow", "AXMainWindow"]
                    .into_iter()
                    .filter_map(|attribute| application.element(attribute))
                    .collect();
            }
            queue.extend(windows);
        }
        let mut found: Vec<(Element, CallMic, bool)> = Vec::new();
        let mut matched: Vec<String> = Vec::new();
        let mut seen: Vec<String> = Vec::new();
        let mut looked = 0usize;
        while let Some(element) = queue.pop_front() {
            if looked >= MUTE_SEARCH_ELEMENTS || started.elapsed() >= MUTE_SEARCH_BUDGET {
                break;
            }
            looked += 1;
            let mut read = ElementAttributes::of(&element, &names);
            if let Some(mic) = read.says() {
                matched.push(read.describe(mic));
                let menu = read.role.as_deref() == Some("AXMenuItem");
                found.push((element, mic, menu));
                continue;
            }
            for label in read.labels.iter().flatten() {
                let words = call_mute::words(label);
                if seen.len() < MUTE_SEEN
                    && ["mic", "mute", "audio"].iter().any(|w| words.contains(w))
                    && !seen.contains(&words)
                {
                    seen.push(words);
                }
            }
            queue.extend(std::mem::take(&mut read.children));
        }
        // Once the call's window showed a mute control, menu items alone are not trusted: they
        // may say "Mute" while the window's control, hidden for now, says you are muted.
        let window = found.iter().any(|(_, _, menu)| !menu);
        self.window_control_seen |= window;
        let found = if self.window_control_seen && !window {
            Vec::new()
        } else {
            call_mute::preferred(found)
        };
        let mic = call_mute::agreed(found.iter().map(|(_, mic)| *mic));
        if mic.is_some() {
            self.controls = found.into_iter().map(|(element, _)| element).collect();
        }
        super::CallMicRead {
            mic,
            seen: if mic.is_some() { Vec::new() } else { seen },
            searched: Some((looked, started.elapsed())),
            matched,
        }
    }
}

/// The most elements one reading of a call's windows copies, and for how long.
const WINDOW_ELEMENTS: usize = 4_000;
const WINDOW_BUDGET: Duration = Duration::from_millis(400);
/// What a reading copies of each element, in one message.
const WINDOW_ATTRIBUTES: [&str; 9] = [
    "AXRole",
    "AXSubrole",
    "AXTitle",
    "AXDescription",
    "AXValue",
    "AXIdentifier",
    "AXDOMIdentifier",
    "AXDOMClassList",
    "AXChildren",
];

/// Copies the windows of a call app and its helpers out of Accessibility, for who is talking.
#[derive(Debug)]
pub(super) struct CallWindowReader {
    id: String,
    asked: std::collections::BTreeSet<i32>,
}

impl CallWindowReader {
    pub(super) fn new(id: &str) -> Self {
        Self {
            id: id.to_owned(),
            asked: std::collections::BTreeSet::new(),
        }
    }

    /// The app's windows now; `None` without Accessibility. A window cut short by
    /// [`WINDOW_ELEMENTS`] or [`WINDOW_BUDGET`] is copied as far as it got.
    pub(super) fn read(&mut self) -> Option<Vec<AxWindow>> {
        if !trusted() {
            return None;
        }
        let started = Instant::now();
        let names = window_attribute_names();
        let helper_prefix = format!("{}.", self.id);
        let mut windows: Vec<Element> = Vec::new();
        for running in NSWorkspace::sharedWorkspace().runningApplications().iter() {
            let Some(bundle) = running.bundleIdentifier().map(|b| b.to_string()) else {
                continue;
            };
            let helper = bundle.starts_with(&helper_prefix);
            if running.isTerminated() || (bundle != self.id && !helper) {
                continue;
            }
            let pid = running.processIdentifier();
            let Some(application) = u32::try_from(pid).ok().and_then(Element::application) else {
                continue;
            };
            if self.asked.insert(pid) {
                // As for the mute control: Chromium builds its tree only when asked.
                application.set("AXManualAccessibility", CFBoolean::new(true));
                if helper {
                    application.set("AXEnhancedUserInterface", CFBoolean::new(true));
                }
            }
            let mut own = application.elements("AXWindows");
            if own.is_empty() {
                own = ["AXFocusedWindow", "AXMainWindow"]
                    .into_iter()
                    .filter_map(|attribute| application.element(attribute))
                    .collect();
            }
            windows.extend(own);
        }
        let mut left = WINDOW_ELEMENTS;
        let copied = windows
            .into_iter()
            .map(|window| {
                let tree = copy_tree(&window, &names, &mut left, started);
                AxWindow {
                    title: tree.title.clone(),
                    tree,
                }
            })
            .collect();
        Some(copied)
    }
}

/// `element` and what is under it, depth first, while `left` and the budget last.
fn copy_tree(
    element: &Element,
    names: &CFArray<CFString>,
    left: &mut usize,
    started: Instant,
) -> AxNode {
    *left = left.saturating_sub(1);
    let values = element.many(names);
    let text = |index: usize| {
        values[index]
            .as_ref()
            .and_then(|v| v.downcast_ref::<CFString>().map(ToString::to_string))
            .filter(|t| !t.is_empty())
    };
    let classes = values[7]
        .as_ref()
        .and_then(|v| v.downcast_ref::<CFArray>())
        .map(|array| {
            // SAFETY: an AX array attribute holds CF objects.
            let array = unsafe { array.cast_unchecked::<CFType>() };
            (0..array.len())
                .filter_map(|i| array.get(i))
                .filter_map(|c| c.downcast_ref::<CFString>().map(ToString::to_string))
                .collect()
        })
        .unwrap_or_default();
    let mut node = AxNode {
        role: text(0).unwrap_or_default(),
        subrole: text(1),
        title: text(2),
        description: text(3),
        value: text(4),
        identifier: text(5).or_else(|| text(6)),
        classes,
        children: Vec::new(),
    };
    let children = values[8]
        .as_ref()
        .map(|v| Element::elements_in(v))
        .unwrap_or_default();
    for child in children {
        if *left == 0 || started.elapsed() >= WINDOW_BUDGET {
            break;
        }
        node.children.push(copy_tree(&child, names, left, started));
    }
    node
}

/// [`WINDOW_ATTRIBUTES`] as a CFArray.
fn window_attribute_names() -> CFRetained<CFArray<CFString>> {
    let names: Vec<CFRetained<CFString>> = WINDOW_ATTRIBUTES
        .iter()
        .map(|n| CFString::from_str(n))
        .collect();
    CFArray::from_retained_objects(&names)
}

/// [`MUTE_ATTRIBUTES`] as a CFArray.
fn attribute_names() -> CFRetained<CFArray<CFString>> {
    let names: Vec<CFRetained<CFString>> = MUTE_ATTRIBUTES
        .iter()
        .map(|n| CFString::from_str(n))
        .collect();
    CFArray::from_retained_objects(&names)
}

#[cfg(test)]
mod tests {
    use super::{
        App, Editable, FieldKind, NO_ANSWER, SECURE_ROLE, Target, Unanswered, says_secure,
        takes_typing, unfocused,
    };

    fn target(answered: bool, asked: Option<bool>) -> Target {
        let (editable, why) = unfocused(answered, asked);
        Target {
            app: App {
                id: Some("com.anthropic.claudefordesktop".into()),
                name: Some("Claude".into()),
                pid: 1,
            },
            editable,
            kind: FieldKind {
                why,
                ..FieldKind::default()
            },
            secure: Some(false),
            answered,
            field: None,
        }
    }

    /// An app too busy to answer is not one without a field: its words are not put quietly on
    /// the clipboard.
    #[test]
    fn an_app_that_did_not_answer_may_have_a_field() {
        assert!(target(false, None).takes_text());
        let group = || Ok(Some("AXGroup".to_owned()));
        let field = || Ok(Some("AXTextArea".to_owned()));
        let (slow, no) = (Err(Unanswered), (Editable::No, "not a text role"));
        assert_eq!(takes_typing(Ok(false), group, false), no);
        let unknown = (Editable::Unknown, NO_ANSWER);
        assert_eq!(takes_typing(slow, group, false), unknown);
        assert_eq!(takes_typing(Ok(false), || Err(Unanswered), false), unknown);
        assert_eq!(takes_typing(slow, field, false).0, Editable::Yes);
    }

    /// Only an app that answered for both its roles has said a field is not for a password.
    #[test]
    fn no_answer_is_not_a_no_to_a_password_field() {
        let text = || Ok(Some("AXTextField".to_owned()));
        let secure = || Ok(Some(SECURE_ROLE.to_owned()));
        assert_eq!(says_secure(text(), || Ok(None)), Ok(false));
        assert_eq!(says_secure(text(), secure), Ok(true));
        assert_eq!(says_secure(secure(), || Err(Unanswered)), Ok(true));
        assert_eq!(says_secure(text(), || Err(Unanswered)), Err(Unanswered));
        assert_eq!(says_secure(Err(Unanswered), || Ok(None)), Err(Unanswered));
    }

    /// An Electron app that refused its tree (seen when Accessibility was granted while Utter ran)
    /// is pasted into, as without Accessibility, rather than the words going quietly to the
    /// clipboard.
    #[test]
    fn an_electron_app_that_refused_its_tree_is_pasted_into() {
        let refused = target(true, Some(false));
        assert_eq!(refused.editable, Editable::Unknown);
        assert_eq!(refused.kind.why, "Electron app refused its tree");
        assert!(refused.takes_text());
        let unbuilt = target(true, Some(true));
        assert_eq!(unbuilt.editable, Editable::Unknown);
        assert!(unbuilt.takes_text());
    }

    /// Any other app with nothing focused has no field: the words are offered.
    #[test]
    fn another_app_with_nothing_focused_takes_no_text() {
        let nothing = target(true, None);
        assert_eq!(nothing.editable, Editable::No);
        assert_eq!(nothing.kind.why, "no focused element");
        assert!(!nothing.takes_text());
    }
}
