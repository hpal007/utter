//! Captures the meeting's microphone half through cpal at the device's own format; each
//! callback cycle is averaged to mono and timestamped on the host clock.

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, Sample, SampleFormat, SizedSample, StreamConfig};
use rtrb::{Consumer, Producer, RingBuffer};

use super::blocks::{Block, BlockReader, BlockWriter, CycleStamp, block_ring};
use crate::audio::{AudioError, Microphone, device_error, open_device, open_or_stand_in};

/// Seconds of microphone audio the ring holds before cycles are dropped.
const RING_SECONDS: f64 = 4.0;

/// A running microphone. Dropping it stops the stream.
pub(crate) struct Mic {
    /// `None` only for a test's microphone, fed by hand.
    stream: Option<cpal::Stream>,
    reader: BlockReader,
    errors: Consumer<cpal::Error>,
    rate: f64,
    pub(crate) name: String,
    pub(crate) id: Option<String>,
    /// The device the recording is pinned to when it does not follow the default input: the
    /// chosen one, or the built-in one.
    pub(crate) pinned_device: Option<String>,
    /// Whether this is the built-in microphone standing in for `pinned_device`, which is not
    /// connected.
    pub(crate) standing_in: bool,
}

impl std::fmt::Debug for Mic {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Mic")
            .field("name", &self.name)
            .field("rate", &self.rate)
            .field("standing_in", &self.standing_in)
            .finish_non_exhaustive()
    }
}

/// The OS's current default microphone id, as `InputDevice::id` gives it.
pub(crate) fn default_input_id() -> Option<String> {
    cpal::default_host()
        .default_input_device()
        .and_then(|d| d.id().ok())
        .map(|id| id.to_string())
}

/// Opens microphones for the mic half: cpal, or a test's fake.
pub(crate) trait MicSource: Send + Sync {
    /// Opens `microphone` alone, never another in its place ([`Mic::start`]).
    fn start(&self, microphone: Microphone<'_>) -> Result<Mic, AudioError>;
    /// Whether the OS lists the microphone `id` now.
    fn listed(&self, id: &str) -> bool;
    /// The current default input's id.
    fn default_id(&self) -> Option<String>;
}

/// The OS's microphones, through cpal.
pub(crate) struct Cpal;

impl MicSource for Cpal {
    fn start(&self, microphone: Microphone<'_>) -> Result<Mic, AudioError> {
        Mic::start(microphone)
    }

    fn listed(&self, id: &str) -> bool {
        let host = cpal::default_host();
        id.parse()
            .ok()
            .is_some_and(|id| host.device_by_id(&id).is_some())
    }

    fn default_id(&self) -> Option<String> {
        default_input_id()
    }
}

/// Which microphone the mic half opens, owned so another thread can open it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum MicOpen {
    /// The built-in microphone, or the default input on a computer without one.
    BuiltIn,
    /// The default input, followed when it changes.
    Default,
    /// Exactly this device.
    Exactly(String),
    /// The chosen device, or the built-in one in its place while it is not connected.
    Chosen(String),
    /// The built-in microphone standing in for the chosen device.
    StandIn(String),
}

impl MicOpen {
    /// What the `microphone` setting opens at Record.
    pub(crate) fn at_record(microphone: Microphone<'_>) -> Self {
        match microphone {
            Microphone::BuiltIn => Self::BuiltIn,
            Microphone::SystemDefault => Self::Default,
            Microphone::Device(id) => Self::Chosen(id.to_owned()),
        }
    }

    /// Opens this microphone from `source`.
    pub(crate) fn open(&self, source: &dyn MicSource) -> Result<Mic, AudioError> {
        match self {
            Self::BuiltIn => source.start(Microphone::BuiltIn),
            Self::Default => source.start(Microphone::SystemDefault),
            Self::Exactly(id) => source.start(Microphone::Device(id)),
            Self::Chosen(id) => {
                let (mic, standing_in) =
                    open_or_stand_in(Microphone::Device(id), |m| source.start(m))?;
                Ok(if standing_in {
                    mic.standing_in_for(id)
                } else {
                    mic
                })
            }
            Self::StandIn(id) => source
                .start(Microphone::BuiltIn)
                .map(|mic| mic.standing_in_for(id)),
        }
    }
}

impl Mic {
    /// Opens `microphone` and starts it; never another in its place.
    pub(crate) fn start(microphone: Microphone<'_>) -> Result<Self, AudioError> {
        let host = cpal::default_host();
        let (device, as_default) = open_device(&host, microphone)?;
        let id = device.id().ok().map(|id| id.to_string());
        let pinned_device = match microphone {
            Microphone::Device(chosen) => Some(chosen.to_owned()),
            _ if as_default => None,
            _ => id.clone(),
        };
        let name = device
            .description()
            .ok()
            .map(|d| d.name().to_owned())
            .or_else(|| id.clone())
            .unwrap_or_else(|| "the microphone".to_owned());
        if let Some(id) = &id {
            crate::audio::remember_name(id, &name);
        }
        let supported = device
            .default_input_config()
            .map_err(|e| device_error(&e, &name))?;
        let rate = f64::from(supported.sample_rate());
        let channels = usize::from(supported.channels()).max(1);
        let (writer, reader) = block_ring(rate, RING_SECONDS);
        let (errors_in, errors) = RingBuffer::<cpal::Error>::new(16);
        let stream = build(
            &device,
            supported.config(),
            supported.sample_format(),
            channels,
            writer,
            errors_in,
        )
        .map_err(|e| device_error(&e, &name))?;
        stream.play().map_err(|e| device_error(&e, &name))?;
        Ok(Self {
            stream: Some(stream),
            reader,
            errors,
            rate,
            name,
            id,
            pinned_device,
            standing_in: false,
        })
    }

    /// Marks this built-in microphone as standing in for `chosen`, so the recording stays pinned
    /// to `chosen` rather than following the default input.
    fn standing_in_for(mut self, chosen: &str) -> Self {
        self.standing_in = true;
        self.pinned_device = Some(chosen.to_owned());
        self
    }

    /// A test microphone at `rate`, returned with the ends a test writes its blocks and errors to.
    #[cfg(test)]
    pub(crate) fn by_hand(
        name: &str,
        id: &str,
        pinned_device: Option<&str>,
        rate: f64,
    ) -> (Self, BlockWriter, Producer<cpal::Error>) {
        let (writer, reader) = block_ring(rate, RING_SECONDS);
        let (errors_in, errors) = RingBuffer::<cpal::Error>::new(16);
        let mic = Self {
            stream: None,
            reader,
            errors,
            rate,
            name: name.to_owned(),
            id: Some(id.to_owned()),
            pinned_device: pinned_device.map(str::to_owned),
            standing_in: false,
        };
        (mic, writer, errors_in)
    }

    pub(crate) fn rate(&self) -> f64 {
        self.rate
    }

    pub(crate) fn drain(&mut self, f: &mut dyn FnMut(Block<'_>)) {
        self.reader.drain(f);
    }

    pub(crate) fn take_dropped(&self) -> u64 {
        self.reader.take_dropped()
    }

    /// The first error meaning the stream has stopped, if any; glitches are skipped.
    pub(crate) fn take_fault(&mut self) -> Option<String> {
        while let Ok(e) = self.errors.pop() {
            match e.kind() {
                cpal::ErrorKind::Xrun
                | cpal::ErrorKind::DeviceChanged
                | cpal::ErrorKind::RealtimeDenied => {}
                _ => return Some(e.to_string()),
            }
        }
        None
    }

    /// Pauses the stream, so the last drain sees every sample.
    pub(crate) fn pause(&self) {
        if let Some(stream) = &self.stream
            && let Err(e) = stream.pause()
        {
            tracing::debug!(device = %self.name, "microphone pause: {e}");
        }
    }
}

fn build(
    device: &cpal::Device,
    config: StreamConfig,
    format: SampleFormat,
    channels: usize,
    writer: BlockWriter,
    errors: Producer<cpal::Error>,
) -> Result<cpal::Stream, cpal::Error> {
    match format {
        SampleFormat::I8 => typed::<i8>(device, config, channels, writer, errors),
        SampleFormat::I16 => typed::<i16>(device, config, channels, writer, errors),
        SampleFormat::I24 => typed::<cpal::I24>(device, config, channels, writer, errors),
        SampleFormat::I32 => typed::<i32>(device, config, channels, writer, errors),
        SampleFormat::U8 => typed::<u8>(device, config, channels, writer, errors),
        SampleFormat::U16 => typed::<u16>(device, config, channels, writer, errors),
        SampleFormat::F32 => typed::<f32>(device, config, channels, writer, errors),
        SampleFormat::F64 => typed::<f64>(device, config, channels, writer, errors),
        other => Err(cpal::Error::with_message(
            cpal::ErrorKind::UnsupportedConfig,
            format!("the microphone delivers {other}, which Utter cannot read"),
        )),
    }
}

fn typed<T>(
    device: &cpal::Device,
    config: StreamConfig,
    channels: usize,
    mut writer: BlockWriter,
    mut errors: Producer<cpal::Error>,
) -> Result<cpal::Stream, cpal::Error>
where
    T: SizedSample,
    f32: FromSample<T>,
{
    let scale = 1.0 / channels as f32;
    device.build_input_stream::<T, _, _>(
        config,
        // Real-time: average to mono and copy only (audio.md, "Real-time thread rules").
        move |data: &[T], info: &cpal::InputCallbackInfo| {
            let frames = data.len() / channels;
            let host_ns = u64::try_from(info.timestamp().capture.as_nanos()).unwrap_or(0);
            let mono = data
                .chunks_exact(channels)
                .map(|frame| frame.iter().map(|&s| f32::from_sample(s)).sum::<f32>() * scale);
            writer.write(
                mono,
                CycleStamp {
                    frames: frames as u32,
                    host_ns,
                    sample_time: -1.0,
                },
            );
        },
        move |e: cpal::Error| {
            let _ = errors.push(e);
        },
        None,
    )
}
