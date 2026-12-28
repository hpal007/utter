//! Microphone capture for dictation and meetings: the device's own format in, 16 kHz mono `f32`
//! chunks out (reference/guides/audio.md). Uses cpal on both OSes (CoreAudio, WASAPI); the
//! OS-independent part, from the callback's copy to the chunks, is in `pipeline`.

pub(crate) mod pipeline;
mod ready;

pub use ready::ReadyMic;

use std::collections::BTreeMap;
use std::str::FromStr;
use std::sync::atomic::Ordering;
use std::sync::mpsc::{Receiver, sync_channel};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{DeviceId, ErrorKind, FromSample, SampleFormat, SizedSample, StreamConfig};
use rtrb::{Producer, RingBuffer};

use pipeline::{Converter, DISCARD, FLUSH, Shared, Worker};

/// The sample rate every consumer receives.
pub const SAMPLE_RATE: u32 = 16_000;

/// Seconds of device audio the ring buffer holds before the callback starts dropping cycles.
const RING_SECONDS: usize = 2;

/// Chunks the channel holds (about 5 s) before the worker blocks on the consumer.
const CHANNEL_CHUNKS: usize = 256;

/// Each microphone's name, by id, as last listed or opened in this run, so a disconnected one
/// can still be named.
static NAMES: Mutex<BTreeMap<String, String>> = Mutex::new(BTreeMap::new());

/// A microphone the user can pick.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct InputDevice {
    /// Stable across launches where the OS allows; the value Settings stores. cpal's `DeviceId`
    /// as text, `<host>:<device>` (the CoreAudio UID or the WASAPI endpoint id).
    pub id: String,
    pub name: String,
    pub is_default: bool,
    /// The computer's own microphone.
    pub built_in: bool,
}

/// Which microphone a capture opens. The built-in one is the default because macOS moves the
/// system default input to any Bluetooth headset that connects, which drops it to a low-quality
/// hands-free profile.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Microphone<'a> {
    /// The computer's own; the OS's default input on a computer without one.
    BuiltIn,
    /// The OS's default input when the capture starts.
    SystemDefault,
    /// One device, by [`InputDevice::id`].
    Device(&'a str),
}

impl<'a> Microphone<'a> {
    /// The one of `devices` a capture would open now, as [`MicCapture::start`] picks it: for a
    /// chosen one that is not listed, the built-in one standing in for it.
    pub fn among(self, devices: &[InputDevice]) -> Option<&InputDevice> {
        let default = || devices.iter().find(|d| d.is_default);
        match self {
            Microphone::BuiltIn => devices.iter().find(|d| d.built_in).or_else(default),
            Microphone::SystemDefault => default(),
            Microphone::Device(id) => devices
                .iter()
                .find(|d| d.id == id)
                .or_else(|| Microphone::BuiltIn.among(devices)),
        }
    }

    /// The chosen microphone's id when `devices` does not list it.
    pub fn missing(self, devices: &[InputDevice]) -> Option<&'a str> {
        match self {
            Microphone::Device(id) if !devices.iter().any(|d| d.id == id) => Some(id),
            _ => None,
        }
    }
}

/// The name microphone `id` had when last listed or opened in this run, for naming one that is no
/// longer listed.
pub fn last_name(id: &str) -> Option<String> {
    NAMES
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .get(id)
        .cloned()
}

/// Records `name` as microphone `id`'s name, for [`last_name`].
pub(crate) fn remember_name(id: &str, name: &str) {
    NAMES
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .insert(id.to_owned(), name.to_owned());
}

/// Opens `microphone` with `open`. If a chosen device is not connected, opens the built-in one
/// instead and returns true with it. Any other failure is returned as is.
pub(crate) fn open_or_stand_in<T>(
    microphone: Microphone<'_>,
    mut open: impl FnMut(Microphone<'_>) -> Result<T, AudioError>,
) -> Result<(T, bool), AudioError> {
    match (microphone, open(microphone)) {
        (Microphone::Device(chosen), Err(AudioError::DeviceNotFound(_))) => {
            tracing::info!(
                chosen,
                "the chosen microphone is not connected; the built-in one stands in"
            );
            open(Microphone::BuiltIn).map(|opened| (opened, true))
        }
        (_, opened) => opened.map(|opened| (opened, false)),
    }
}

/// A run of 16 kHz mono samples, -1.0..=1.0, in capture order.
#[derive(Debug, Clone)]
pub struct AudioChunk {
    pub samples: Vec<f32>,
    /// Root mean square of `samples`, 0.0..=1.0, for the overlay's level.
    pub level: f32,
}

#[derive(Debug, thiserror::Error)]
pub enum AudioError {
    #[error("no microphone is connected")]
    NoDevice,
    #[error("the microphone \"{0}\" is not connected")]
    DeviceNotFound(String),
    #[error("microphone access is turned off for Utter")]
    PermissionDenied,
    #[error("the microphone stopped: {0}")]
    Stream(String),
    /// The far side of a meeting (this computer's sound) could not be recorded.
    #[error("{0}")]
    SystemAudio(String),
}

/// The microphones the OS offers now. A device that vanishes while being listed is left out.
pub fn input_devices() -> Result<Vec<InputDevice>, AudioError> {
    let host = cpal::default_host();
    let default_id = host.default_input_device().and_then(|d| d.id().ok());
    let devices = host.input_devices().map_err(|e| device_error(&e, ""))?;
    let built_in = BuiltInMics::now();
    let mut out = Vec::new();
    for device in devices {
        let Ok(id) = device.id() else { continue };
        let is_default = default_id.as_ref() == Some(&id);
        let built_in = built_in.is(&device, &id);
        let id = id.to_string();
        let name = device_name(&device).unwrap_or_else(|| id.clone());
        remember_name(&id, &name);
        out.push(InputDevice {
            id,
            name,
            is_default,
            built_in,
        });
    }
    Ok(out)
}

/// The device `microphone` names, never a stand-in ([`open_or_stand_in`] does that). For
/// [`Microphone::BuiltIn`], the default input when the computer has no microphone of its own.
/// Returns true with it when the device was opened as the default input, which a meeting
/// follows when the default changes.
pub(crate) fn open_device(
    host: &cpal::Host,
    microphone: Microphone<'_>,
) -> Result<(cpal::Device, bool), AudioError> {
    let default = || {
        host.default_input_device()
            .map(|device| (device, true))
            .ok_or(AudioError::NoDevice)
    };
    match microphone {
        Microphone::Device(id) => {
            let not_found = || AudioError::DeviceNotFound(id.to_owned());
            let parsed = DeviceId::from_str(id).map_err(|_| not_found())?;
            host.device_by_id(&parsed)
                .map(|device| (device, false))
                .ok_or_else(not_found)
        }
        Microphone::BuiltIn => {
            let built_in = BuiltInMics::now();
            match host
                .input_devices()
                .map_err(|e| device_error(&e, ""))?
                .find(|device| device.id().is_ok_and(|id| built_in.is(device, &id)))
            {
                Some(device) => Ok((device, false)),
                None => default(),
            }
        }
        Microphone::SystemDefault => default(),
    }
}

/// Identifies the computer's own microphones: by Core Audio's built-in transport type on macOS,
/// where cpal does not report it, and by cpal's built-in interface type elsewhere.
struct BuiltInMics {
    #[cfg(target_os = "macos")]
    uids: Vec<String>,
}

impl BuiltInMics {
    fn now() -> Self {
        Self {
            #[cfg(target_os = "macos")]
            uids: crate::meeting::built_in_uids(),
        }
    }

    #[cfg(target_os = "macos")]
    fn is(&self, _device: &cpal::Device, id: &DeviceId) -> bool {
        self.uids.iter().any(|uid| uid == id.id())
    }

    #[cfg(not(target_os = "macos"))]
    fn is(&self, device: &cpal::Device, _id: &DeviceId) -> bool {
        device
            .description()
            .is_ok_and(|d| d.interface_type() == cpal::InterfaceType::BuiltIn)
    }
}

/// Reads a capture's newest chunk level (RMS). It outlives the capture, keeping the last level.
#[derive(Debug, Clone)]
pub struct LevelTap(Arc<pipeline::Shared>);

impl LevelTap {
    /// The newest chunk's RMS, 0 before the first.
    pub fn rms(&self) -> f32 {
        f32::from_bits(self.0.level.load(Ordering::Relaxed))
    }
}

/// A running capture. Dropping it stops the stream without flushing.
pub struct MicCapture {
    stream: Option<cpal::Stream>,
    worker: Option<JoinHandle<()>>,
    shared: Arc<Shared>,
    device_name: String,
    /// The built-in microphone was opened because the chosen one is not connected.
    standing_in: bool,
}

/// A microphone that is open and not listening yet.
struct Opened {
    stream: cpal::Stream,
    worker: Worker,
    shared: Arc<Shared>,
    device_name: String,
    chunks: Receiver<AudioChunk>,
}

impl Opened {
    /// Opens `microphone` alone, with no stand-in, at its own format.
    fn open(microphone: Microphone<'_>) -> Result<Self, AudioError> {
        let asked = Instant::now();
        let host = cpal::default_host();
        let (device, _) = open_device(&host, microphone)?;
        let name = device_name(&device).unwrap_or_else(|| match microphone {
            Microphone::Device(id) => id.to_owned(),
            _ => "default microphone".to_owned(),
        });
        if let Ok(id) = device.id() {
            remember_name(&id.to_string(), &name);
        }

        // The device's own config, never 16 kHz (audio.md, "Pitfalls").
        let supported = device
            .default_input_config()
            .map_err(|e| device_error(&e, &name))?;
        let rate = supported.sample_rate();
        let channels = supported.channels();
        let format = supported.sample_format();
        let converter = Converter::new(rate, channels)?;

        let capacity = rate as usize * RING_SECONDS * usize::from(channels);
        let (mut producer, mut consumer) = RingBuffer::<f32>::new(capacity);
        pipeline::prefault(&mut producer, &mut consumer);
        let (errors_in, errors) = RingBuffer::<cpal::Error>::new(16);
        let shared = Arc::new(Shared::default());

        let stream = build_stream(
            &device,
            supported.config(),
            format,
            producer,
            errors_in,
            &shared,
        )
        .map_err(|e| device_error(&e, &name))?;

        let (tx, rx) = sync_channel(CHANNEL_CHUNKS);
        let worker = Worker {
            samples: consumer,
            errors,
            converter,
            shared: Arc::clone(&shared),
            tx,
            device: name.clone(),
        };
        tracing::info!(
            device = %name,
            rate,
            channels,
            format = %format,
            open_ms = asked.elapsed().as_millis() as u64,
            "microphone open"
        );
        Ok(Self {
            stream,
            worker,
            shared,
            device_name: name,
            chunks: rx,
        })
    }

    /// Whether the device went before it was started.
    fn is_lost(&mut self) -> bool {
        while let Ok(error) = self.worker.errors.pop() {
            if !matches!(error.kind(), ErrorKind::Xrun | ErrorKind::RealtimeDenied) {
                return true;
            }
        }
        false
    }

    /// Starts listening.
    fn start(self) -> Result<(MicCapture, Receiver<AudioChunk>), AudioError> {
        let worker = self.worker;
        let handle = thread::Builder::new()
            .name("utter-mic".into())
            .spawn(move || worker.run())
            .map_err(|e| AudioError::Stream(format!("cannot start the audio thread: {e}")))?;
        // Built before `play()`, so a failed start still stops the stream and the worker.
        let capture = MicCapture {
            stream: Some(self.stream),
            worker: Some(handle),
            shared: self.shared,
            device_name: self.device_name,
            standing_in: false,
        };
        if let Some(stream) = &capture.stream {
            stream
                .play()
                .map_err(|e| device_error(&e, &capture.device_name))?;
        }
        Ok((capture, self.chunks))
    }
}

impl std::fmt::Debug for MicCapture {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MicCapture")
            .field("device_name", &self.device_name)
            .field("running", &self.stream.is_some())
            .field("standing_in", &self.standing_in)
            .finish_non_exhaustive()
    }
}

impl MicCapture {
    /// Opens `microphone` at its own format (or the built-in one if a chosen one is not
    /// connected) and starts delivering 16 kHz mono chunks of about 20 ms on the returned
    /// channel, from a worker thread (never from the audio callback).
    pub fn start(
        microphone: Microphone<'_>,
    ) -> Result<(MicCapture, Receiver<AudioChunk>), AudioError> {
        let ((mut capture, chunks), standing_in) = open_or_stand_in(microphone, Self::open)?;
        capture.standing_in = standing_in;
        Ok((capture, chunks))
    }

    /// [`start`](Self::start) for `microphone` alone, with no stand-in.
    fn open(microphone: Microphone<'_>) -> Result<(MicCapture, Receiver<AudioChunk>), AudioError> {
        Opened::open(microphone)?.start()
    }

    /// Waits up to `limit` for the first sound; false when the capture failed first.
    fn runs_within(&self, limit: Duration) -> bool {
        let asked = Instant::now();
        while asked.elapsed() < limit {
            if self.shared.delivers.load(Ordering::Relaxed) {
                return true;
            }
            let failure = self.shared.failure.lock();
            if failure.unwrap_or_else(PoisonError::into_inner).is_some() {
                return false;
            }
            thread::sleep(Duration::from_millis(1));
        }
        true
    }

    /// The name of the device actually opened.
    pub fn device_name(&self) -> &str {
        &self.device_name
    }

    /// Whether the built-in microphone was opened because the chosen one is not connected.
    pub fn stands_in(&self) -> bool {
        self.standing_in
    }

    /// The newest chunk's level, readable from any thread while the chunks wait in the channel
    /// (the overlay's meter, which must not wait for the speech model).
    pub fn level_tap(&self) -> LevelTap {
        LevelTap(Arc::clone(&self.shared))
    }

    /// Why the capture ended before `stop` (device lost, access withdrawn), returned once;
    /// `None` while it runs or after a normal stop.
    pub fn take_failure(&self) -> Option<AudioError> {
        self.shared
            .failure
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
    }

    /// Stops the stream, sends what is still buffered (the resampler's tail included), then
    /// closes the channel. Returns once the last chunk is sent, so it waits while the channel
    /// is full and its receiver is still alive.
    pub fn stop(mut self) {
        self.shutdown(FLUSH);
    }

    /// Stops callbacks first, so the worker's last drain sees every sample, then tells the
    /// worker how to end and waits for it.
    fn shutdown(&mut self, mode: u8) {
        if let Some(stream) = self.stream.take() {
            if let Err(e) = stream.pause() {
                tracing::debug!(device = %self.device_name, "microphone pause: {e}");
            }
            drop(stream);
        }
        let Some(worker) = self.worker.take() else {
            return;
        };
        self.shared.state.store(mode, Ordering::Release);
        worker.thread().unpark();
        if worker.join().is_err() {
            tracing::error!(device = %self.device_name, "microphone worker panicked");
        }
    }
}

impl Drop for MicCapture {
    fn drop(&mut self) {
        self.shutdown(DISCARD);
    }
}

/// The device's human-readable name, if it is still there.
fn device_name(device: &cpal::Device) -> Option<String> {
    // Not `to_string()`: cpal's `Display` fails, and `to_string` panics, for a vanished device.
    device.description().ok().map(|d| d.name().to_owned())
}

/// The `AudioError` for a cpal error while opening `name`.
pub(crate) fn device_error(e: &cpal::Error, name: &str) -> AudioError {
    match e.kind() {
        ErrorKind::PermissionDenied => AudioError::PermissionDenied,
        ErrorKind::DeviceNotAvailable if !name.is_empty() => {
            AudioError::DeviceNotFound(name.to_owned())
        }
        ErrorKind::DeviceNotAvailable => AudioError::NoDevice,
        _ => AudioError::Stream(e.to_string()),
    }
}

/// Builds the input stream for whichever sample format the device delivers.
fn build_stream(
    device: &cpal::Device,
    config: StreamConfig,
    format: SampleFormat,
    producer: Producer<f32>,
    errors: Producer<cpal::Error>,
    shared: &Arc<Shared>,
) -> Result<cpal::Stream, cpal::Error> {
    let shared = Arc::clone(shared);
    match format {
        SampleFormat::I8 => build_typed::<i8>(device, config, producer, errors, shared),
        SampleFormat::I16 => build_typed::<i16>(device, config, producer, errors, shared),
        SampleFormat::I24 => build_typed::<cpal::I24>(device, config, producer, errors, shared),
        SampleFormat::I32 => build_typed::<i32>(device, config, producer, errors, shared),
        SampleFormat::I64 => build_typed::<i64>(device, config, producer, errors, shared),
        SampleFormat::U8 => build_typed::<u8>(device, config, producer, errors, shared),
        SampleFormat::U16 => build_typed::<u16>(device, config, producer, errors, shared),
        SampleFormat::U24 => build_typed::<cpal::U24>(device, config, producer, errors, shared),
        SampleFormat::U32 => build_typed::<u32>(device, config, producer, errors, shared),
        SampleFormat::U64 => build_typed::<u64>(device, config, producer, errors, shared),
        SampleFormat::F32 => build_typed::<f32>(device, config, producer, errors, shared),
        SampleFormat::F64 => build_typed::<f64>(device, config, producer, errors, shared),
        other => Err(cpal::Error::with_message(
            ErrorKind::UnsupportedConfig,
            format!("the microphone delivers {other}, which Utter cannot read"),
        )),
    }
}

/// Builds the input stream for samples of type `T`.
fn build_typed<T>(
    device: &cpal::Device,
    config: StreamConfig,
    mut producer: Producer<f32>,
    mut errors: Producer<cpal::Error>,
    shared: Arc<Shared>,
) -> Result<cpal::Stream, cpal::Error>
where
    T: SizedSample,
    f32: FromSample<T>,
{
    device.build_input_stream::<T, _, _>(
        config,
        // Real-time: copy only (audio.md, "Real-time thread rules").
        move |data: &[T], _: &cpal::InputCallbackInfo| {
            pipeline::write_frames(data, &mut producer, &shared.dropped);
            shared.delivers.store(true, Ordering::Relaxed);
        },
        // Moves the error to the worker; a full ring drops it here.
        move |e: cpal::Error| {
            let _ = errors.push(e);
        },
        None,
    )
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn the_built_in_microphone_is_used_unless_another_is_chosen() {
        let device = |id: &str, is_default, built_in| InputDevice {
            id: id.into(),
            name: id.into(),
            is_default,
            built_in,
        };
        let laptop = [
            device("coreaudio:speaker", true, false),
            device("coreaudio:BuiltInMicrophoneDevice", false, true),
            device("coreaudio:usb", false, false),
        ];
        let id =
            |m: Microphone<'_>, devices: &[InputDevice]| m.among(devices).map(|d| d.id.clone());
        assert_eq!(
            id(Microphone::BuiltIn, &laptop).as_deref(),
            Some("coreaudio:BuiltInMicrophoneDevice")
        );
        assert_eq!(
            id(Microphone::SystemDefault, &laptop).as_deref(),
            Some("coreaudio:speaker")
        );
        assert_eq!(
            id(Microphone::Device("coreaudio:usb"), &laptop).as_deref(),
            Some("coreaudio:usb")
        );
        assert_eq!(Microphone::Device("coreaudio:usb").missing(&laptop), None);
        // A chosen one that is not listed: the built-in one stands in for it.
        assert_eq!(
            id(Microphone::Device("coreaudio:gone"), &laptop).as_deref(),
            Some("coreaudio:BuiltInMicrophoneDevice")
        );
        assert_eq!(
            Microphone::Device("coreaudio:gone").missing(&laptop),
            Some("coreaudio:gone")
        );
        assert_eq!(Microphone::BuiltIn.missing(&laptop), None);
        assert_eq!(Microphone::SystemDefault.missing(&laptop), None);
        // No built-in microphone: the system default, for unset and for a chosen one not listed.
        let desktop = [device("coreaudio:usb", true, false)];
        assert_eq!(
            id(Microphone::BuiltIn, &desktop).as_deref(),
            Some("coreaudio:usb")
        );
        assert_eq!(
            id(Microphone::Device("coreaudio:gone"), &desktop).as_deref(),
            Some("coreaudio:usb")
        );
    }

    /// What a dictation opens for a chosen microphone as it disconnects and comes back: the
    /// built-in one while the chosen one is not connected, the chosen one again once it is.
    #[test]
    fn the_built_in_microphone_stands_in_for_a_chosen_one_not_connected() {
        let connected = std::cell::RefCell::new(vec!["coreaudio:airpods"]);
        let open = |microphone: Microphone<'_>| match microphone {
            Microphone::Device(id) if connected.borrow().contains(&id) => Ok(id.to_owned()),
            Microphone::Device(id) => Err(AudioError::DeviceNotFound(id.to_owned())),
            Microphone::BuiltIn => Ok("built-in".to_owned()),
            Microphone::SystemDefault => Ok("system default".to_owned()),
        };
        let airpods = Microphone::Device("coreaudio:airpods");
        let opened = |microphone| open_or_stand_in(microphone, open).unwrap();
        assert_eq!(opened(airpods), ("coreaudio:airpods".to_owned(), false));
        // An iPhone call takes them.
        connected.borrow_mut().clear();
        assert_eq!(opened(airpods), ("built-in".to_owned(), true));
        assert_eq!(opened(airpods), ("built-in".to_owned(), true));
        // They come back: the next take opens them.
        connected.borrow_mut().push("coreaudio:airpods");
        assert_eq!(opened(airpods), ("coreaudio:airpods".to_owned(), false));
        // Unset and the system default are as before.
        assert_eq!(opened(Microphone::BuiltIn), ("built-in".to_owned(), false));
        assert_eq!(
            opened(Microphone::SystemDefault),
            ("system default".to_owned(), false)
        );
        // Only a disconnected microphone gets a stand-in; any other error is returned.
        let refused = open_or_stand_in(airpods, |_| -> Result<(), _> {
            Err(AudioError::PermissionDenied)
        });
        assert!(matches!(refused, Err(AudioError::PermissionDenied)));
        // With no microphone at all, the stand-in's own error is returned.
        let none = open_or_stand_in(airpods, |microphone| -> Result<(), _> {
            match microphone {
                Microphone::Device(id) => Err(AudioError::DeviceNotFound(id.to_owned())),
                _ => Err(AudioError::NoDevice),
            }
        });
        assert!(matches!(none, Err(AudioError::NoDevice)));
    }

    /// `open_device` reports a disconnected microphone as not found; picking a stand-in is
    /// [`open_or_stand_in`]'s job. Opens no stream.
    #[test]
    fn missing_device_id_is_not_found() {
        let host = cpal::default_host();
        let err = open_device(&host, Microphone::Device("coreaudio:no-such-device")).unwrap_err();
        assert!(matches!(err, AudioError::DeviceNotFound(_)), "{err:?}");
        let err = open_device(&host, Microphone::Device("not an id")).unwrap_err();
        assert!(matches!(err, AudioError::DeviceNotFound(_)), "{err:?}");
    }

    #[test]
    fn a_microphone_is_named_after_it_is_gone() {
        assert_eq!(last_name("coreaudio:test-only-airpods"), None);
        remember_name("coreaudio:test-only-airpods", "AirPods Pro");
        assert_eq!(
            last_name("coreaudio:test-only-airpods").as_deref(),
            Some("AirPods Pro")
        );
    }

    /// Opens the default microphone for a second; needs a microphone and access to it.
    #[test]
    #[ignore = "opens the real default microphone"]
    fn default_microphone_delivers_chunks() {
        let devices = input_devices().unwrap();
        eprintln!("input devices: {devices:#?}");
        let (capture, rx) = MicCapture::start(Microphone::SystemDefault).unwrap();
        eprintln!("opened {}", capture.device_name());
        let started = Instant::now();
        let mut chunks = Vec::new();
        while started.elapsed() < Duration::from_secs(1) {
            if let Ok(c) = rx.recv_timeout(Duration::from_millis(100)) {
                chunks.push(c);
            }
        }
        capture.stop();
        chunks.extend(rx.iter());
        let samples: usize = chunks.iter().map(|c| c.samples.len()).sum();
        let peak = chunks.iter().map(|c| c.level).fold(0.0, f32::max);
        eprintln!(
            "{} chunks, {samples} samples ({:.2} s), peak level {peak:.4}",
            chunks.len(),
            samples as f32 / SAMPLE_RATE as f32
        );
        assert!(!chunks.is_empty(), "no audio arrived");
        assert!(samples >= SAMPLE_RATE as usize / 2);
    }
}
