//! Far-side capture on macOS: a Core Audio process tap of everything playing except Utter,
//! on a private aggregate of the default output. Needs macOS 14.2 and no permission.

// Core Audio's constants keep Apple's names, also where they are matched.
#![allow(non_upper_case_globals)]

use std::ffi::c_void;
use std::mem::size_of;
use std::ptr::{NonNull, addr_of};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU32, Ordering};

use objc2::AnyThread;
use objc2_core_audio::{
    AudioConvertHostTimeToNanos, AudioDeviceCreateIOProcID, AudioDeviceDestroyIOProcID,
    AudioDeviceIOProcID, AudioDeviceStart, AudioDeviceStop, AudioGetCurrentHostTime,
    AudioHardwareCreateAggregateDevice, AudioHardwareCreateProcessTap,
    AudioHardwareDestroyAggregateDevice, AudioHardwareDestroyProcessTap,
    AudioObjectAddPropertyListener, AudioObjectGetPropertyData, AudioObjectGetPropertyDataSize,
    AudioObjectID, AudioObjectPropertyAddress, AudioObjectPropertySelector,
    AudioObjectRemovePropertyListener, CATapDescription, CATapMuteBehavior,
    kAudioAggregateDeviceIsPrivateKey, kAudioAggregateDeviceIsStackedKey,
    kAudioAggregateDeviceMainSubDeviceKey, kAudioAggregateDeviceNameKey,
    kAudioAggregateDeviceSubDeviceListKey, kAudioAggregateDeviceTapListKey,
    kAudioAggregateDeviceUIDKey, kAudioDevicePropertyDeviceIsAlive,
    kAudioDevicePropertyDeviceIsRunningSomewhere, kAudioDevicePropertyDeviceUID,
    kAudioDevicePropertyNominalSampleRate, kAudioDevicePropertyTransportType,
    kAudioDeviceTransportTypeBluetooth, kAudioDeviceTransportTypeBluetoothLE,
    kAudioDeviceTransportTypeBuiltIn, kAudioDeviceTransportTypeUSB,
    kAudioHardwarePropertyDefaultOutputDevice, kAudioHardwarePropertyDevices,
    kAudioHardwarePropertyProcessObjectList, kAudioObjectPropertyElementMain,
    kAudioObjectPropertyName, kAudioObjectPropertyScopeGlobal, kAudioObjectSystemObject,
    kAudioObjectUnknown, kAudioProcessPropertyBundleID, kAudioProcessPropertyIsRunningInput,
    kAudioProcessPropertyPID, kAudioSubDeviceUIDKey, kAudioSubTapDriftCompensationKey,
    kAudioSubTapUIDKey, kAudioTapPropertyFormat,
};
use objc2_core_audio_types::{
    AudioBuffer, AudioBufferList, AudioStreamBasicDescription, AudioTimeStamp, AudioTimeStampFlags,
    kAudioFormatFlagIsFloat, kAudioFormatFlagIsNonInterleaved, kAudioFormatLinearPCM,
};
use objc2_core_foundation::{CFArray, CFBoolean, CFDictionary, CFRetained, CFString, CFType};
use objc2_foundation::{NSArray, NSNumber, NSString};
use utter_core::meetings::DeviceFollow;

use super::MeasuredRate;
use super::blocks::{Block, BlockReader, BlockWriter, CycleStamp, block_ring};
use crate::audio::AudioError;

/// Seconds of far-side audio the ring holds before cycles are dropped.
const RING_SECONDS: f64 = 4.0;
/// The most channels a tap cycle is averaged over.
const MAX_CHANNELS: usize = 16;

/// What the listeners have seen since the recorder last looked; one recording at a time.
static CHANGED: AtomicU32 = AtomicU32::new(0);
const OUTPUT_CHANGED: u32 = 1;
const DEVICE_GONE: u32 = 2;
const FORMAT_CHANGED: u32 = 4;
const RATE_CHANGED: u32 = 8;
const PROCESSES_CHANGED: u32 = 16;

/// The process that plays the sound of a web view, for the app that shows it.
const WEB_VIEW_PLAYER: &str = "com.apple.WebKit.GPU";

/// A buffer arrives every cycle while the tap runs, so two seconds of nothing is a stall.
pub(crate) const STALLS_WHEN_SILENT: bool = true;

/// Host seconds now, on the clock both halves are timestamped on (Core Audio host time).
pub(crate) fn host_now() -> f64 {
    // SAFETY: plain calls with no arguments to check.
    unsafe { AudioConvertHostTimeToNanos(AudioGetCurrentHostTime()) as f64 / 1e9 }
}

/// What the IO proc reads, owned by `FarSide` and freed only after the proc is destroyed.
struct Callback {
    writer: BlockWriter,
    channels: usize,
    interleaved: bool,
}

/// One running tap: the tap, its aggregate, the IO proc and the listeners. Rebuilt whole when the
/// output or its format changes; dropping it tears everything down.
pub(crate) struct FarSide {
    tap: AudioObjectID,
    aggregate: AudioObjectID,
    proc_id: AudioDeviceIOProcID,
    output: AudioObjectID,
    output_uid: String,
    output_name: String,
    /// Rate (the measured one when it differs), channels, interleaved.
    format: (f64, u32, bool),
    /// The rate the tap reported.
    reported_rate: f64,
    nominal_at_start: Option<f64>,
    /// Utter's own process objects, which the tap leaves out.
    own: Vec<AudioObjectID>,
    callback: *mut Callback,
    reader: BlockReader,
    listeners: Vec<(AudioObjectID, AudioObjectPropertySelector)>,
    running: bool,
}

impl std::fmt::Debug for FarSide {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FarSide")
            .field("output", &self.output_name)
            .field("rate", &self.format.0)
            .finish_non_exhaustive()
    }
}

// SAFETY: the Core Audio objects are plain ids usable from any thread; the callback state is only
// touched by the IO proc until `Drop` destroys the proc, then freed by `FarSide`.
unsafe impl Send for FarSide {}

fn address(selector: AudioObjectPropertySelector) -> AudioObjectPropertyAddress {
    AudioObjectPropertyAddress {
        mSelector: selector,
        mScope: kAudioObjectPropertyScopeGlobal,
        mElement: kAudioObjectPropertyElementMain,
    }
}

/// A fixed-size property of `object`.
fn get<T: Copy>(
    object: AudioObjectID,
    selector: AudioObjectPropertySelector,
    mut value: T,
) -> Option<T> {
    let address = address(selector);
    let mut size = size_of::<T>() as u32;
    // SAFETY: `value` is a live `T` of `size` bytes the call writes into.
    let status = unsafe {
        AudioObjectGetPropertyData(
            object,
            NonNull::from(&address),
            0,
            std::ptr::null(),
            NonNull::from(&mut size),
            NonNull::from(&mut value).cast(),
        )
    };
    (status == 0).then_some(value)
}

/// A string property of `object`; Core Audio hands over a retained `CFString`.
fn get_string(object: AudioObjectID, selector: AudioObjectPropertySelector) -> Option<String> {
    let raw: *const CFString = get(object, selector, std::ptr::null())?;
    let raw = NonNull::new(raw.cast_mut())?;
    // SAFETY: the property's value is a +1 `CFString` this takes ownership of.
    let string = unsafe { CFRetained::from_raw(raw) };
    Some(string.to_string())
}

fn default_output() -> Option<AudioObjectID> {
    get(
        kAudioObjectSystemObject as AudioObjectID,
        kAudioHardwarePropertyDefaultOutputDevice,
        kAudioObjectUnknown,
    )
    .filter(|&id| id != kAudioObjectUnknown)
}

fn is_alive(device: AudioObjectID) -> bool {
    get(device, kAudioDevicePropertyDeviceIsAlive, 0u32).is_some_and(|alive| alive != 0)
}

fn nominal_rate(device: AudioObjectID) -> Option<f64> {
    get(device, kAudioDevicePropertyNominalSampleRate, 0f64).filter(|&r| r > 0.0)
}

/// The device's transport, named for the log.
fn transport(device: AudioObjectID) -> &'static str {
    match get(device, kAudioDevicePropertyTransportType, 0u32) {
        Some(kAudioDeviceTransportTypeBuiltIn) => "built-in",
        Some(kAudioDeviceTransportTypeBluetooth | kAudioDeviceTransportTypeBluetoothLE) => {
            "bluetooth"
        }
        Some(kAudioDeviceTransportTypeUSB) => "usb",
        Some(_) => "other",
        None => "unknown",
    }
}

/// The Core Audio UIDs of the computer's built-in devices (built-in transport), inputs and
/// outputs.
pub(crate) fn built_in_uids() -> Vec<String> {
    object_list(kAudioHardwarePropertyDevices)
        .into_iter()
        .filter(|&device| {
            get(device, kAudioDevicePropertyTransportType, 0u32)
                == Some(kAudioDeviceTransportTypeBuiltIn)
        })
        .filter_map(|device| get_string(device, kAudioDevicePropertyDeviceUID))
        .collect()
}

fn tap_format(tap: AudioObjectID) -> Option<AudioStreamBasicDescription> {
    let empty = AudioStreamBasicDescription {
        mSampleRate: 0.0,
        mFormatID: 0,
        mFormatFlags: 0,
        mBytesPerPacket: 0,
        mFramesPerPacket: 0,
        mBytesPerFrame: 0,
        mChannelsPerFrame: 0,
        mBitsPerChannel: 0,
        mReserved: 0,
    };
    get(tap, kAudioTapPropertyFormat, empty).filter(|f| f.mSampleRate > 0.0)
}

/// The bundle ids of the processes taking microphone input now.
pub(crate) fn microphone_holders() -> Vec<String> {
    // No device running means no process takes input: the cheap answer while idle.
    let running = object_list(kAudioHardwarePropertyDevices)
        .into_iter()
        .any(|device| {
            get(device, kAudioDevicePropertyDeviceIsRunningSomewhere, 0u32)
                .is_some_and(|on| on != 0)
        });
    if !running {
        return Vec::new();
    }
    object_list(kAudioHardwarePropertyProcessObjectList)
        .into_iter()
        .filter(|&id| get(id, kAudioProcessPropertyIsRunningInput, 0u32).is_some_and(|on| on != 0))
        .filter_map(|id| get_string(id, kAudioProcessPropertyBundleID))
        .filter(|id| !id.is_empty())
        .collect()
}

/// The process macOS holds responsible for `pid`: the app itself, for a helper macOS started for
/// it. The call is not in Apple's headers, so it is looked up; `None` where it is missing.
fn responsible_for(pid: i32) -> Option<i32> {
    type Responsible = unsafe extern "C" fn(i32) -> i32;
    static CALL: OnceLock<Option<Responsible>> = OnceLock::new();
    let call = (*CALL.get_or_init(|| {
        // SAFETY: a lookup by a NUL-terminated name among the libraries already loaded.
        let found = unsafe {
            libc::dlsym(
                libc::RTLD_DEFAULT,
                c"responsibility_get_pid_responsible_for_pid".as_ptr(),
            )
        };
        if found.is_null() {
            tracing::warn!("a meeting played in Utter during a call will be recorded into it");
            return None;
        }
        // SAFETY: the symbol is a C function taking and returning a pid.
        Some(unsafe { std::mem::transmute::<*mut c_void, Responsible>(found) })
    }))?;
    // SAFETY: takes any pid; a negative answer means it has none.
    Some(unsafe { call(pid) }).filter(|&pid| pid > 0)
}

/// Whether the process `pid` plays Utter's sound: Utter (`us`), or the player of its web views.
/// Every app's web views have a player of the same name, told apart by who is responsible.
fn plays_for(
    us: i32,
    pid: i32,
    bundle: impl FnOnce() -> Option<String>,
    responsible_for: impl Fn(i32) -> Option<i32>,
) -> bool {
    pid == us
        || bundle().as_deref() == Some(WEB_VIEW_PLAYER)
            && responsible_for(pid).is_some_and(|app| Some(app) == responsible_for(us))
}

/// The Core Audio process objects that play Utter's own sound, left out of the tap.
fn own_processes() -> Vec<AudioObjectID> {
    let us = std::process::id() as i32;
    object_list(kAudioHardwarePropertyProcessObjectList)
        .into_iter()
        .filter(|&id| {
            get(id, kAudioProcessPropertyPID, 0i32).is_some_and(|pid| {
                let bundle = || get_string(id, kAudioProcessPropertyBundleID);
                plays_for(us, pid, bundle, responsible_for)
            })
        })
        .collect()
}

/// The system object's list of objects under `selector`: its devices or its processes.
fn object_list(selector: AudioObjectPropertySelector) -> Vec<AudioObjectID> {
    let system = kAudioObjectSystemObject as AudioObjectID;
    let address = address(selector);
    let mut size = 0u32;
    // SAFETY: `size` is a live u32 the call writes.
    let status = unsafe {
        AudioObjectGetPropertyDataSize(
            system,
            NonNull::from(&address),
            0,
            std::ptr::null(),
            NonNull::from(&mut size),
        )
    };
    if status != 0 || size == 0 {
        return Vec::new();
    }
    let mut ids = vec![kAudioObjectUnknown; size as usize / size_of::<AudioObjectID>()];
    // SAFETY: `ids` holds `size` bytes of `AudioObjectID`s for the call to fill.
    let status = unsafe {
        AudioObjectGetPropertyData(
            system,
            NonNull::from(&address),
            0,
            std::ptr::null(),
            NonNull::from(&mut size),
            NonNull::new(ids.as_mut_ptr().cast()).unwrap_or(NonNull::dangling()),
        )
    };
    if status != 0 {
        return Vec::new();
    }
    ids.truncate(size as usize / size_of::<AudioObjectID>());
    ids
}

fn cf_key(key: &std::ffi::CStr) -> CFRetained<CFString> {
    CFString::from_str(key.to_str().unwrap_or_default())
}

/// The private aggregate's description: the output as its only sub-device, the tap with drift
/// compensation, a fresh UID each time.
fn aggregate_description(
    output_uid: &str,
    tap_uid: &str,
    unique: &str,
) -> CFRetained<CFDictionary> {
    let sub_device = CFDictionary::<CFString, CFType>::from_slices(
        &[&*cf_key(kAudioSubDeviceUIDKey)],
        &[&**CFString::from_str(output_uid)],
    );
    let tap = CFDictionary::<CFString, CFType>::from_slices(
        &[
            &*cf_key(kAudioSubTapUIDKey),
            &*cf_key(kAudioSubTapDriftCompensationKey),
        ],
        &[&**CFString::from_str(tap_uid), &**CFBoolean::new(true)],
    );
    let sub_devices = CFArray::from_objects(&[&*sub_device]);
    let taps = CFArray::from_objects(&[&*tap]);
    let keys = [
        cf_key(kAudioAggregateDeviceNameKey),
        cf_key(kAudioAggregateDeviceUIDKey),
        cf_key(kAudioAggregateDeviceMainSubDeviceKey),
        cf_key(kAudioAggregateDeviceIsPrivateKey),
        cf_key(kAudioAggregateDeviceIsStackedKey),
        cf_key(kAudioAggregateDeviceSubDeviceListKey),
        cf_key(kAudioAggregateDeviceTapListKey),
    ];
    let name = CFString::from_str("Utter meeting capture");
    let uid = CFString::from_str(&format!("utter.meeting-tap.{unique}"));
    let main = CFString::from_str(output_uid);
    let values: [&CFType; 7] = [
        &name,
        &uid,
        &main,
        CFBoolean::new(true),
        CFBoolean::new(false),
        &sub_devices,
        &taps,
    ];
    let key_refs: Vec<&CFString> = keys.iter().map(|k| &**k).collect();
    let dictionary = CFDictionary::<CFString, CFType>::from_slices(&key_refs, &values);
    // SAFETY: a dictionary of CF types is a `CFDictionary` whatever its typed parameters.
    unsafe { CFRetained::cast_unchecked(dictionary) }
}

/// The IO proc: copies the tap's buffers, the last in the list, averaged to mono, into the ring
/// with the cycle's time. Real-time safe.
unsafe extern "C-unwind" fn io_proc(
    _device: AudioObjectID,
    _now: NonNull<AudioTimeStamp>,
    input: NonNull<AudioBufferList>,
    input_time: NonNull<AudioTimeStamp>,
    _output: NonNull<AudioBufferList>,
    _output_time: NonNull<AudioTimeStamp>,
    client: *mut c_void,
) -> i32 {
    // SAFETY: `client` is the `Callback` `FarSide` owns, alive until after the proc is destroyed,
    // and only this proc touches it while it runs.
    let state = unsafe { &mut *client.cast::<Callback>() };
    // SAFETY: Core Audio passes a valid list and time stamp for the cycle.
    let (list, time) = unsafe { (input.as_ref(), input_time.as_ref()) };
    let count = list.mNumberBuffers as usize;
    let first_buffer = addr_of!(list.mBuffers).cast::<AudioBuffer>();
    let buffer = |i: usize| -> AudioBuffer {
        // SAFETY: `i < mNumberBuffers`, the list's variable-length array.
        unsafe { *first_buffer.add(i) }
    };
    let host_ns = if time.mFlags.contains(AudioTimeStampFlags::HostTimeValid) {
        // SAFETY: a pure conversion of the cycle's host time.
        unsafe { AudioConvertHostTimeToNanos(time.mHostTime) }
    } else {
        0
    };
    let sample_time = if time.mFlags.contains(AudioTimeStampFlags::SampleTimeValid) {
        time.mSampleTime
    } else {
        -1.0
    };
    let channels = state.channels;
    let scale = 1.0 / channels as f32;
    if state.interleaved {
        if count == 0 {
            return 0;
        }
        let b = buffer(count - 1);
        if b.mData.is_null() {
            return 0;
        }
        let frames = b.mDataByteSize as usize / size_of::<f32>() / channels;
        // SAFETY: the buffer holds `frames * channels` floats.
        let data = unsafe { std::slice::from_raw_parts(b.mData.cast::<f32>(), frames * channels) };
        let mono = data
            .chunks_exact(channels)
            .map(|frame| frame.iter().sum::<f32>() * scale);
        state.writer.write(
            mono,
            CycleStamp {
                frames: frames as u32,
                host_ns,
                sample_time,
            },
        );
    } else {
        if count < channels {
            return 0;
        }
        let mut pointers = [std::ptr::null::<f32>(); MAX_CHANNELS];
        let mut frames = usize::MAX;
        for (c, pointer) in pointers.iter_mut().enumerate().take(channels) {
            let b = buffer(count - channels + c);
            if b.mData.is_null() {
                return 0;
            }
            *pointer = b.mData.cast::<f32>();
            frames = frames.min(b.mDataByteSize as usize / size_of::<f32>());
        }
        let mono = (0..frames).map(|i| {
            let mut sum = 0.0;
            for pointer in &pointers[..channels] {
                // SAFETY: each channel buffer holds at least `frames` floats.
                sum += unsafe { *pointer.add(i) };
            }
            sum * scale
        });
        state.writer.write(
            mono,
            CycleStamp {
                frames: frames as u32,
                host_ns,
                sample_time,
            },
        );
    }
    0
}

/// Notes which property changed; the recorder checks what it means. Never touches a capture.
unsafe extern "C-unwind" fn listener(
    _object: AudioObjectID,
    count: u32,
    addresses: NonNull<AudioObjectPropertyAddress>,
    _client: *mut c_void,
) -> i32 {
    // SAFETY: Core Audio passes `count` addresses.
    let addresses = unsafe { std::slice::from_raw_parts(addresses.as_ptr(), count as usize) };
    for a in addresses {
        let bit = match a.mSelector {
            kAudioHardwarePropertyDefaultOutputDevice => OUTPUT_CHANGED,
            kAudioDevicePropertyDeviceIsAlive => DEVICE_GONE,
            kAudioTapPropertyFormat => FORMAT_CHANGED,
            kAudioDevicePropertyNominalSampleRate => RATE_CHANGED,
            kAudioHardwarePropertyProcessObjectList => PROCESSES_CHANGED,
            _ => 0,
        };
        CHANGED.fetch_or(bit, Ordering::Relaxed);
    }
    0
}

/// Fails a start with the tap's or aggregate's status.
fn failed(what: &str, status: i32) -> AudioError {
    AudioError::SystemAudio(format!(
        "could not record this computer's sound ({what}: status {status})"
    ))
}

impl FarSide {
    /// Builds and starts a tap on the default output. `measured` is a rate an output was found
    /// to deliver at instead of the one its tap reported.
    pub(crate) fn start(measured: Option<&MeasuredRate>) -> Result<Self, AudioError> {
        let own = own_processes();
        let excluded: Vec<_> = own
            .iter()
            .map(|&id| NSNumber::numberWithUnsignedInt(id))
            .collect();
        let excluded = NSArray::from_retained_slice(&excluded);
        // SAFETY: a freshly allocated description initialised with a list of process objects.
        let description = unsafe {
            CATapDescription::initStereoGlobalTapButExcludeProcesses(
                CATapDescription::alloc(),
                &excluded,
            )
        };
        // SAFETY: plain setters on a description this code owns.
        unsafe {
            description.setName(&NSString::from_str("Utter meeting capture"));
            description.setPrivate(true);
            // The tapped audio keeps playing.
            description.setMuteBehavior(CATapMuteBehavior::Unmuted);
        }
        let mut tap = kAudioObjectUnknown;
        // SAFETY: `tap` is a live id the call writes.
        let status = unsafe { AudioHardwareCreateProcessTap(Some(&description), &mut tap) };
        if status != 0 || tap == kAudioObjectUnknown {
            return Err(failed("process tap", status));
        }
        // SAFETY: a getter on the description.
        let tap_uid = unsafe { description.UUID().UUIDString() }.to_string();
        let mut built = Self {
            tap,
            aggregate: kAudioObjectUnknown,
            proc_id: None,
            output: kAudioObjectUnknown,
            output_uid: String::new(),
            output_name: String::new(),
            format: (0.0, 0, true),
            reported_rate: 0.0,
            nominal_at_start: None,
            own,
            callback: std::ptr::null_mut(),
            reader: block_ring(1.0, 1.0).1,
            listeners: Vec::new(),
            running: false,
        };

        let output = default_output().ok_or(AudioError::NoDevice)?;
        let output_uid =
            get_string(output, kAudioDevicePropertyDeviceUID).ok_or(AudioError::NoDevice)?;
        built.output = output;
        built.output_name =
            get_string(output, kAudioObjectPropertyName).unwrap_or_else(|| output_uid.clone());
        built.output_uid = output_uid;
        let unique = format!("{}.{}", std::process::id(), (host_now() * 1e6) as u64);
        let description = aggregate_description(&built.output_uid, &tap_uid, &unique);
        let mut aggregate = kAudioObjectUnknown;
        // SAFETY: `aggregate` is a live id the call writes.
        let status = unsafe {
            AudioHardwareCreateAggregateDevice(&description, NonNull::from(&mut aggregate))
        };
        if status != 0 {
            return Err(failed("aggregate device", status));
        }
        built.aggregate = aggregate;

        // The tap's own format, not the aggregate's first input stream.
        let asbd = tap_format(tap).ok_or_else(|| failed("tap format", -1))?;
        let is_float = asbd.mFormatFlags & kAudioFormatFlagIsFloat != 0;
        if asbd.mFormatID != kAudioFormatLinearPCM || !is_float || asbd.mBitsPerChannel != 32 {
            return Err(AudioError::SystemAudio(format!(
                "this computer's sound comes as {} Hz, {} channels, flags {}, not 32-bit float",
                asbd.mSampleRate, asbd.mChannelsPerFrame, asbd.mFormatFlags
            )));
        }
        let channels = asbd.mChannelsPerFrame.max(1);
        if channels as usize > MAX_CHANNELS {
            return Err(AudioError::SystemAudio(format!(
                "this computer's sound has {channels} channels"
            )));
        }
        let interleaved = asbd.mFormatFlags & kAudioFormatFlagIsNonInterleaved == 0;
        let mut rate = asbd.mSampleRate;
        if let Some(m) = measured
            && m.device_key == built.output_uid
            && m.reported == rate
        {
            rate = m.actual;
        }
        built.format = (rate, channels, interleaved);
        built.reported_rate = asbd.mSampleRate;
        built.nominal_at_start = nominal_rate(output);

        let (writer, reader) = block_ring(rate, RING_SECONDS);
        built.reader = reader;
        built.callback = Box::into_raw(Box::new(Callback {
            writer,
            channels: channels as usize,
            interleaved,
        }));
        let mut proc_id: AudioDeviceIOProcID = None;
        // SAFETY: `callback` stays alive until `Drop` has destroyed the proc; `proc_id` is written.
        let status = unsafe {
            AudioDeviceCreateIOProcID(
                aggregate,
                Some(io_proc),
                built.callback.cast(),
                NonNull::from(&mut proc_id),
            )
        };
        if status != 0 || proc_id.is_none() {
            return Err(failed("IO proc", status));
        }
        built.proc_id = proc_id;
        CHANGED.store(0, Ordering::Relaxed);
        built.listen(
            kAudioObjectSystemObject as AudioObjectID,
            kAudioHardwarePropertyDefaultOutputDevice,
        );
        built.listen(
            kAudioObjectSystemObject as AudioObjectID,
            kAudioHardwarePropertyProcessObjectList,
        );
        built.listen(output, kAudioDevicePropertyDeviceIsAlive);
        built.listen(output, kAudioDevicePropertyNominalSampleRate);
        built.listen(tap, kAudioTapPropertyFormat);
        // What changed before its listener was registered is not missed.
        CHANGED.fetch_or(PROCESSES_CHANGED, Ordering::Relaxed);
        if default_output() != Some(output) {
            CHANGED.fetch_or(OUTPUT_CHANGED, Ordering::Relaxed);
        }
        if nominal_rate(output) != built.nominal_at_start {
            CHANGED.fetch_or(RATE_CHANGED, Ordering::Relaxed);
        }
        // SAFETY: the aggregate and its proc exist.
        let status = unsafe { AudioDeviceStart(aggregate, built.proc_id) };
        if status != 0 {
            return Err(failed("start", status));
        }
        built.running = true;
        tracing::info!(
            rate,
            channels,
            interleaved,
            output = %built.output_uid,
            transport = transport(output),
            "system audio tap started"
        );
        Ok(built)
    }

    fn listen(&mut self, object: AudioObjectID, selector: AudioObjectPropertySelector) {
        let a = address(selector);
        // SAFETY: a plain function listener with no client data.
        let status = unsafe {
            AudioObjectAddPropertyListener(
                object,
                NonNull::from(&a),
                Some(listener),
                std::ptr::null_mut(),
            )
        };
        if status == 0 {
            self.listeners.push((object, selector));
        } else {
            // Without it a change of output or rate is found only by a stall.
            tracing::warn!(
                object,
                selector,
                status,
                "a system audio listener did not register"
            );
        }
    }

    pub(crate) fn rate(&self) -> f64 {
        self.format.0
    }

    pub(crate) fn device(&self) -> &str {
        &self.output_name
    }

    pub(crate) fn device_key(&self) -> &str {
        &self.output_uid
    }

    pub(crate) fn drain(&mut self, f: &mut dyn FnMut(Block<'_>)) {
        self.reader.drain(f);
    }

    pub(crate) fn take_dropped(&self) -> u64 {
        self.reader.take_dropped()
    }

    /// Why the tap must be rebuilt now, if it must: checked against the device.
    pub(crate) fn change(&mut self) -> Option<String> {
        let bits = CHANGED.swap(0, Ordering::Relaxed);
        if bits & OUTPUT_CHANGED != 0 {
            let output = default_output();
            let uid = output.and_then(|o| get_string(o, kAudioDevicePropertyDeviceUID));
            if DeviceFollow::follows(Some(&self.output_uid), uid.as_deref()) {
                let name = output
                    .and_then(|o| get_string(o, kAudioObjectPropertyName))
                    .or(uid)
                    .unwrap_or_else(|| "another device".to_owned());
                return Some(format!("the output changed to {name}"));
            }
        }
        if bits & DEVICE_GONE != 0 && !is_alive(self.output) {
            return Some(format!("{} went away", self.output_name));
        }
        if bits & FORMAT_CHANGED != 0 {
            let now = tap_format(self.tap);
            let changed = now.is_none_or(|f| {
                f.mSampleRate != self.reported_rate
                    || f.mChannelsPerFrame != self.format.1
                    || (f.mFormatFlags & kAudioFormatFlagIsNonInterleaved == 0) != self.format.2
            });
            if changed {
                return Some(format!("the sound format on {} changed", self.output_name));
            }
        }
        if bits & RATE_CHANGED != 0 && nominal_rate(self.output) != self.nominal_at_start {
            return Some(format!("the sample rate on {} changed", self.output_name));
        }
        // A web view's player starts with the first sound it plays, or again after a crash.
        if bits & PROCESSES_CHANGED != 0 && own_processes().iter().any(|id| !self.own.contains(id))
        {
            return Some("Utter started another process that plays sound".to_owned());
        }
        None
    }

    /// Stops the IO proc, so the last drain sees every cycle.
    pub(crate) fn stop(&mut self) {
        if self.running {
            // SAFETY: the aggregate and its proc exist; stopping waits for the proc to return.
            unsafe { AudioDeviceStop(self.aggregate, self.proc_id) };
            self.running = false;
        }
    }
}

impl Drop for FarSide {
    fn drop(&mut self) {
        self.stop();
        for (object, selector) in self.listeners.drain(..) {
            let a = address(selector);
            // SAFETY: removes the listener added with the same object, address and function.
            unsafe {
                AudioObjectRemovePropertyListener(
                    object,
                    NonNull::from(&a),
                    Some(listener),
                    std::ptr::null_mut(),
                )
            };
        }
        if self.proc_id.is_some() {
            // SAFETY: the proc was created on this aggregate and is stopped.
            unsafe { AudioDeviceDestroyIOProcID(self.aggregate, self.proc_id) };
            self.proc_id = None;
        }
        if self.aggregate != kAudioObjectUnknown {
            // SAFETY: an aggregate this capture created.
            unsafe { AudioHardwareDestroyAggregateDevice(self.aggregate) };
        }
        if self.tap != kAudioObjectUnknown {
            // SAFETY: a tap this capture created.
            unsafe { AudioHardwareDestroyProcessTap(self.tap) };
        }
        if !self.callback.is_null() {
            // SAFETY: made by `Box::into_raw` in `start`; the proc that read it is destroyed.
            drop(unsafe { Box::from_raw(self.callback) });
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    /// A meeting played in Utter's window comes from WebKit's player, not from Utter's process;
    /// Safari's player has the same name and is part of the call.
    #[test]
    fn the_player_of_our_web_views_is_ours_and_another_apps_is_not() {
        let (us, ours, safaris) = (10, 11, 21);
        let app_of = |pid| Some(if pid == safaris { 20 } else { us });
        let player = || Some(WEB_VIEW_PLAYER.to_owned());
        assert!(plays_for(us, us, || None, app_of));
        assert!(plays_for(us, ours, player, app_of));
        assert!(!plays_for(us, safaris, player, app_of));
        // A program started from Utter is not Utter, nor is anyone's when nobody can say.
        assert!(!plays_for(
            us,
            12,
            || Some("com.example.app".into()),
            app_of
        ));
        assert!(!plays_for(us, ours, player, |_| None));
    }

    /// macOS answers whose process this is.
    #[test]
    fn macos_says_who_is_responsible() {
        assert!(responsible_for(std::process::id() as i32).is_some());
    }

    /// Taps this Mac while `afplay` plays a system sound: blocks arrive at the tap's rate, in
    /// order on the host clock, with the sound in them. Needs no permission.
    #[test]
    #[ignore = "taps this Mac's real output"]
    fn the_tap_hears_what_plays() {
        let mut far = FarSide::start(None).unwrap();
        eprintln!("tapping {} at {} Hz", far.device(), far.rate());
        let mut player = std::process::Command::new("afplay")
            .arg("/System/Library/Sounds/Glass.aiff")
            .spawn()
            .unwrap();
        let mut frames = 0usize;
        let mut peak = 0.0f32;
        let mut hosts = Vec::new();
        let until = host_now() + 2.0;
        while host_now() < until {
            far.drain(&mut |b| {
                frames += b.samples.len();
                peak = b.samples.iter().fold(peak, |p, s| p.max(s.abs()));
                hosts.extend(b.host);
            });
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        let _ = player.wait();
        far.stop();
        far.drain(&mut |b| frames += b.samples.len());
        eprintln!(
            "{frames} frames, peak {peak:.3}, dropped {}",
            far.take_dropped()
        );
        assert!(frames as f64 > far.rate() * 1.5, "{frames} frames");
        assert!(hosts.windows(2).all(|w| w[1] > w[0]));
        assert!(peak > 0.01, "nothing heard, peak {peak}");
    }

    /// What Utter itself plays is left out of the tap.
    #[test]
    #[ignore = "plays a tone on this Mac's real output"]
    fn our_own_sound_is_left_out() {
        use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
        let device = cpal::default_host().default_output_device().unwrap();
        let config = device.default_output_config().unwrap();
        let rate = config.sample_rate() as f32;
        let channels = usize::from(config.channels());
        let mut phase = 0.0f32;
        let stream = device
            .build_output_stream::<f32, _, _>(
                config.config(),
                move |out: &mut [f32], _| {
                    for frame in out.chunks_mut(channels) {
                        phase = (phase + 1000.0 / rate) % 1.0;
                        frame.fill(0.2 * (phase * std::f32::consts::TAU).sin());
                    }
                },
                |_| {},
                None,
            )
            .unwrap();
        stream.play().unwrap();
        let mut far = FarSide::start(None).unwrap();
        let mut peak = 0.0f32;
        let mut frames = 0;
        let until = host_now() + 1.5;
        while host_now() < until {
            far.drain(&mut |b| {
                frames += b.samples.len();
                peak = b.samples.iter().fold(peak, |p, s| p.max(s.abs()));
            });
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        drop(stream);
        eprintln!("{frames} frames, peak {peak:.4}");
        assert!(frames > 0);
        assert!(peak < 0.01, "our own tone reached the tap, peak {peak}");
    }
}
