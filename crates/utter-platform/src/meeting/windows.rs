//! Far-side capture on Windows: WASAPI process loopback of everything playing except Utter's
//! process tree, on a dedicated thread, requested as 48 kHz stereo `f32` and averaged to mono.
//! Needs Windows 11 (build 20348 or later). Also which apps take microphone input, for call
//! detection.

use std::collections::{BTreeSet, HashMap};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError, SyncSender};
use std::sync::{Arc, OnceLock};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use ::windows::Win32::Foundation::{CloseHandle, E_FAIL, FILETIME, HANDLE};
use ::windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};
use ::windows::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};
use ::windows::Win32::System::Threading::{
    GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
};
use utter_core::meetings::call_apps::{self, WINDOWS_ANCESTORS, WindowsProcess};
use wasapi::{
    AudioCaptureClient, AudioClient, BufferInfo, DeviceEnumerator, Direction, SampleType,
    SessionState, StreamMode, WasapiError, WaveFormat,
};

use super::MeasuredRate;
use super::blocks::{Block, BlockReader, BlockWriter, CycleStamp, block_ring};
use crate::audio::AudioError;

/// Process loopback may deliver nothing while nothing plays, so a quiet far side is no stall.
pub(crate) const STALLS_WHEN_SILENT: bool = false;

/// The rate the stream is asked for; Windows converts to it.
const FORMAT_RATE: usize = 48_000;
/// Channels the stream is asked for.
const CHANNELS: usize = 2;
/// Bytes in one interleaved stereo `f32` frame.
const FRAME_BYTES: usize = CHANNELS * size_of::<f32>();
/// The largest packet read; a larger one is counted dropped.
const BUFFER_FRAMES: usize = FORMAT_RATE;
/// Seconds of far-side audio the ring holds before cycles are dropped.
const RING_SECONDS: f64 = 4.0;
/// Milliseconds one wait for the stream's event lasts.
const WAIT_MS: u32 = 20;
/// How far behind now the silence pump stops, in nanoseconds (audio.md, "Clock alignment").
const PUMP_MARGIN_NS: u64 = 50_000_000;
/// The most silence one pump write covers, in seconds.
const PUMP_MAX_SECONDS: f64 = 1.0;
/// Overlap with audio already written that is kept rather than trimmed, in nanoseconds.
const TRIM_AFTER_NS: u64 = 1_000_000;
/// How long `start` waits for the stream to open.
const OPEN_TIMEOUT: Duration = Duration::from_secs(5);

/// The far side's name for people.
const DEVICE_NAME: &str = "this computer's sound";
/// The far side's key for a measured rate; process loopback is not tied to one output.
const DEVICE_KEY: &str = "process-loopback";

/// Performance-counter ticks per second, read once.
fn frequency() -> i64 {
    static FREQUENCY: OnceLock<i64> = OnceLock::new();
    *FREQUENCY.get_or_init(|| {
        let mut ticks = 0i64;
        // SAFETY: `ticks` is a live i64 the call writes; it cannot fail on Windows XP or later.
        let _ = unsafe { QueryPerformanceFrequency(&mut ticks) };
        ticks.max(1)
    })
}

/// The performance counter now, in ticks.
fn counter() -> i64 {
    let mut ticks = 0i64;
    // SAFETY: `ticks` is a live i64 the call writes; it cannot fail on Windows XP or later.
    let _ = unsafe { QueryPerformanceCounter(&mut ticks) };
    ticks
}

/// The apps taking microphone input now, by lower-cased executable name: each process with an
/// active capture session on any microphone, named for the app it works for
/// ([`call_apps::windows_holder`]).
pub(crate) fn microphone_holders() -> Vec<String> {
    let capturing = capturing_processes();
    if capturing.is_empty() {
        return Vec::new();
    }
    let processes = processes();
    capturing
        .into_iter()
        .filter_map(|pid| call_apps::windows_holder(&ancestry(pid, &processes)))
        .collect()
}

/// The ids of the processes with an active capture session now, the system sounds' (id 0) left
/// out. Opens COM on this thread for the read; a thread already in another apartment keeps it.
fn capturing_processes() -> BTreeSet<u32> {
    // `S_FALSE`, COM already open here, is a success that must be closed too.
    let _com = wasapi::initialize_mta().is_ok().then_some(Com);
    match capture_sessions() {
        Ok(found) => found,
        Err(error) => {
            tracing::debug!(%error, "the microphones' sessions were not read");
            BTreeSet::new()
        }
    }
}

/// Reads every active microphone's sessions; a device or session that cannot be read is
/// skipped. Every COM object is released on return.
fn capture_sessions() -> Result<BTreeSet<u32>, WasapiError> {
    let devices = DeviceEnumerator::new()?.get_device_collection(Direction::Capture)?;
    let mut found = BTreeSet::new();
    for device in &devices {
        let Ok(sessions) = device
            .and_then(|device| device.get_iaudiosessionmanager())
            .and_then(|manager| manager.get_audiosessionenumerator())
        else {
            continue;
        };
        for session in (&sessions).into_iter().flatten() {
            if session.get_state().ok() == Some(SessionState::Active)
                && let Ok(pid) = session.get_process_id()
                && pid != 0
            {
                found.insert(pid);
            }
        }
    }
    Ok(found)
}

/// A kernel handle, closed on drop.
struct Owned(HANDLE);

impl Drop for Owned {
    fn drop(&mut self) {
        // SAFETY: the handle came from `CreateToolhelp32Snapshot` or `OpenProcess` and is closed
        // exactly once.
        let _ = unsafe { CloseHandle(self.0) };
    }
}

/// Every running process's executable name and parent id, by process id.
fn processes() -> HashMap<u32, (String, u32)> {
    let mut table = HashMap::new();
    // SAFETY: plain call; the handle is owned by `Owned`.
    let Ok(snapshot) = (unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) }) else {
        return table;
    };
    let snapshot = Owned(snapshot);
    let mut entry = PROCESSENTRY32W {
        dwSize: size_of::<PROCESSENTRY32W>() as u32,
        ..Default::default()
    };
    // SAFETY: `entry` is a live `PROCESSENTRY32W` with `dwSize` set, as the call requires.
    let mut more = unsafe { Process32FirstW(snapshot.0, &raw mut entry) }.is_ok();
    while more {
        let name = &entry.szExeFile;
        let length = name.iter().position(|&c| c == 0).unwrap_or(name.len());
        table.insert(
            entry.th32ProcessID,
            (
                String::from_utf16_lossy(&name[..length]),
                entry.th32ParentProcessID,
            ),
        );
        // SAFETY: as above.
        more = unsafe { Process32NextW(snapshot.0, &raw mut entry) }.is_ok();
    }
    table
}

/// The process `pid` and then its ancestors, nearest first, up to [`WINDOWS_ANCESTORS`] of
/// them, each with when it started.
fn ancestry(pid: u32, processes: &HashMap<u32, (String, u32)>) -> Vec<WindowsProcess> {
    let mut chain = Vec::new();
    let mut current = pid;
    while chain.len() <= WINDOWS_ANCESTORS {
        let Some((executable, parent)) = processes.get(&current) else {
            break;
        };
        chain.push(WindowsProcess {
            executable: executable.clone(),
            started: started(current),
        });
        if *parent == 0 || *parent == current {
            break;
        }
        current = *parent;
    }
    chain
}

/// When the process `pid` started, in 100 ns units since 1601; `None` when it cannot be opened.
fn started(pid: u32) -> Option<u64> {
    // SAFETY: plain call; the handle is owned by `Owned`.
    let process =
        Owned(unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) }.ok()?);
    let mut times = [FILETIME::default(); 4];
    let [created, exited, kernel, user] = &mut times;
    // SAFETY: the four out pointers are live `FILETIME`s; the handle is open for the call.
    unsafe { GetProcessTimes(process.0, created, exited, kernel, user) }.ok()?;
    Some(u64::from(created.dwHighDateTime) << 32 | u64::from(created.dwLowDateTime))
}

/// Host seconds now: the performance counter, the clock cpal stamps the microphone with and
/// `GetBuffer`'s QPC position is on.
pub(crate) fn host_now() -> f64 {
    counter() as f64 / frequency() as f64
}

/// Host nanoseconds now, on `host_now`'s clock, given the counter's `frequency`.
fn host_now_ns(frequency: i64) -> u64 {
    let ticks = counter().max(0) as u128;
    (ticks * 1_000_000_000 / frequency.max(1) as u128) as u64
}

/// The HRESULT a WASAPI error carries, or `E_FAIL` when it carries none.
fn hresult(error: &WasapiError) -> u32 {
    match error {
        WasapiError::Windows(e) => e.code().0 as u32,
        _ => E_FAIL.0 as u32,
    }
}

/// What the capture thread and the control side share.
#[derive(Debug, Default)]
struct Shared {
    /// Set by the control side to end the thread.
    stop: AtomicBool,
    /// Set when the thread has returned, also by unwinding.
    ended: AtomicBool,
    /// The HRESULT the thread stopped on; 0 while it runs or when it stopped cleanly.
    failed: AtomicU32,
    /// Packets too large for the buffer, never written.
    oversized: AtomicU64,
    /// Frames of real packets left out because silence already covered their time.
    trimmed: AtomicU64,
    /// Frames of silence the pump wrote.
    padded: AtomicU64,
    /// Packets Windows flagged as following a gap.
    discontinuities: AtomicU64,
}

/// Marks the thread ended when it returns or unwinds.
struct Ended(Arc<Shared>);

impl Drop for Ended {
    fn drop(&mut self) {
        self.0.ended.store(true, Ordering::Release);
    }
}

/// COM on a thread, closed when the thread is done with it. Made only after `initialize_mta`
/// succeeds on that thread.
struct Com;

impl Drop for Com {
    fn drop(&mut self) {
        // SAFETY: a `Com` exists only after `initialize_mta` succeeded on this thread, and it is
        // dropped there; `capture` and `capture_sessions` own every COM object and return before
        // it drops.
        unsafe { wasapi::deinitialize() };
    }
}

/// The capture thread's side: places each packet, or silence, on the host clock and writes it to
/// the ring. Real-time safe: no allocation, lock or log.
struct Writer {
    writer: BlockWriter,
    ns_per_frame: f64,
    /// Host nanoseconds just after the last frame written.
    end_ns: u64,
    pump_max_frames: usize,
    shared: Arc<Shared>,
}

impl Writer {
    fn duration_ns(&self, frames: usize) -> u64 {
        (frames as f64 * self.ns_per_frame).round() as u64
    }

    /// Writes one packet of `frames` interleaved stereo frames from `bytes`. An unstamped packet
    /// is placed where the last one ended, so every block carries a host time; a stamped one
    /// that starts inside time already written loses the overlap.
    fn packet(&mut self, bytes: &[u8], frames: usize, info: &BufferInfo) {
        if info.flags.data_discontinuity {
            self.shared.discontinuities.fetch_add(1, Ordering::Relaxed);
        }
        let stamped = !info.flags.timestamp_error && info.timestamp != 0;
        let start = if stamped {
            info.timestamp.saturating_mul(100)
        } else {
            self.end_ns
        };
        let mut skip = 0;
        if start < self.end_ns {
            let overlap = self.end_ns - start;
            if overlap > TRIM_AFTER_NS {
                skip = ((overlap as f64 / self.ns_per_frame).round() as usize).min(frames);
                self.shared
                    .trimmed
                    .fetch_add(skip as u64, Ordering::Relaxed);
            }
        }
        let kept = frames - skip;
        if kept > 0 {
            let stamp = CycleStamp {
                frames: kept as u32,
                host_ns: start + self.duration_ns(skip),
                sample_time: -1.0,
            };
            // A packet flagged silent arrives as zeros: wasapi writes them in place of its data.
            let data = bytes
                .get(skip * FRAME_BYTES..frames * FRAME_BYTES)
                .unwrap_or(&[]);
            self.writer.write(mono(data), stamp);
        }
        self.end_ns = self.end_ns.max(start + self.duration_ns(frames));
    }

    /// Writes silence from the last frame written up to `PUMP_MARGIN_NS` before `now_ns`.
    fn pump(&mut self, now_ns: u64) {
        let target = now_ns.saturating_sub(PUMP_MARGIN_NS);
        while target > self.end_ns {
            let frames = ((target - self.end_ns) as f64 / self.ns_per_frame).floor() as usize;
            let frames = frames.min(self.pump_max_frames);
            if frames == 0 {
                return;
            }
            self.writer.write(
                std::iter::repeat(0.0),
                CycleStamp {
                    frames: frames as u32,
                    host_ns: self.end_ns,
                    sample_time: -1.0,
                },
            );
            self.shared
                .padded
                .fetch_add(frames as u64, Ordering::Relaxed);
            self.end_ns += self.duration_ns(frames);
        }
    }
}

/// Interleaved stereo little-endian `f32` frames, each averaged to one sample.
fn mono(bytes: &[u8]) -> impl Iterator<Item = f32> + '_ {
    let (frames, _) = bytes.as_chunks::<FRAME_BYTES>();
    frames.iter().map(|&[l0, l1, l2, l3, r0, r1, r2, r3]| {
        (f32::from_le_bytes([l0, l1, l2, l3]) + f32::from_le_bytes([r0, r1, r2, r3])) * 0.5
    })
}

/// The capture thread: opens the stream, reports to `opened`, then reads until stopped or a
/// read fails.
fn capture_thread(writer: Writer, opened: SyncSender<Result<(), AudioError>>) {
    let shared = Arc::clone(&writer.shared);
    let _ended = Ended(Arc::clone(&shared));
    // This thread only, never Tauri's main thread (audio.md, "Far side on Windows").
    if let Err(e) = wasapi::initialize_mta().ok() {
        let _ = opened.send(Err(AudioError::SystemAudio(format!(
            "could not record {DEVICE_NAME} (COM: WASAPI error 0x{:08X})",
            e.code().0 as u32
        ))));
        return;
    }
    let _com = Com;
    capture(writer, &opened, &shared);
}

/// Starts an activated loopback client as an event-driven shared stream of 48 kHz stereo `f32`,
/// Windows converting to it; the error names the step that failed.
fn open(
    client: &mut AudioClient,
) -> Result<(wasapi::Handle, AudioCaptureClient), (&'static str, WasapiError)> {
    let format = WaveFormat::new(32, 32, SampleType::Float, FORMAT_RATE, CHANNELS, None);
    let mode = StreamMode::EventsShared {
        autoconvert: true,
        buffer_duration_hns: 0,
    };
    client
        .initialize_client(&format, Direction::Capture, mode, None)
        .map_err(|e| ("initialize", e))?;
    let event = client.set_get_eventhandle().map_err(|e| ("event", e))?;
    let capture = client
        .get_audiocaptureclient()
        .map_err(|e| ("capture client", e))?;
    client.start_stream().map_err(|e| ("start", e))?;
    Ok((event, capture))
}

/// Opens process loopback, then runs the read loop; every COM object is released before COM is
/// closed.
fn capture(mut writer: Writer, opened: &SyncSender<Result<(), AudioError>>, shared: &Shared) {
    // `false` excludes the target's process tree: everything but Utter (audio.md, "Pitfalls").
    let mut client = match AudioClient::new_application_loopback_client(std::process::id(), false) {
        Ok(client) => client,
        Err(e) => {
            let _ = opened.send(Err(AudioError::SystemAudio(format!(
                "process loopback needs Windows 11 (build 20348 or later); {DEVICE_NAME} could \
                 not be recorded (WASAPI error 0x{:08X}: {e})",
                hresult(&e)
            ))));
            return;
        }
    };
    let (event, capture) = match open(&mut client) {
        Ok(opened) => opened,
        Err((what, e)) => {
            let _ = opened.send(Err(AudioError::SystemAudio(format!(
                "could not record {DEVICE_NAME} ({what}: WASAPI error 0x{:08X}: {e})",
                hresult(&e)
            ))));
            return;
        }
    };
    let frequency = frequency();
    writer.end_ns = host_now_ns(frequency);
    // Allocated once, before the loop.
    let mut bytes = vec![0u8; BUFFER_FRAMES * FRAME_BYTES];
    if opened.send(Ok(())).is_err() {
        let _ = client.stop_stream();
        return;
    }

    'run: while !shared.stop.load(Ordering::Acquire) {
        // A timeout is normal while nothing plays.
        let _ = event.wait_for_event(WAIT_MS);
        let mut delivered = false;
        loop {
            match capture.get_next_packet_size() {
                Ok(Some(0) | None) => break,
                Ok(Some(_)) => {}
                Err(e) => {
                    shared.failed.store(hresult(&e), Ordering::Relaxed);
                    break 'run;
                }
            }
            match capture.read_from_device(&mut bytes) {
                Ok((0, _)) => break,
                Ok((frames, info)) => {
                    delivered = true;
                    writer.packet(&bytes, frames as usize, &info);
                }
                // The packet was released unread.
                Err(WasapiError::DataLengthTooShort { .. }) => {
                    shared.oversized.fetch_add(1, Ordering::Relaxed);
                }
                Err(e) => {
                    shared.failed.store(hresult(&e), Ordering::Relaxed);
                    break 'run;
                }
            }
        }
        if !delivered {
            writer.pump(host_now_ns(frequency));
        }
    }
    let _ = client.stop_stream();
}

/// One running process-loopback capture and its thread. Rebuilt whole after a read error;
/// dropping it stops and joins the thread.
#[derive(Debug)]
pub(crate) struct FarSide {
    rate: f64,
    reader: BlockReader,
    shared: Arc<Shared>,
    thread: Option<JoinHandle<()>>,
    /// Whether `change` has already reported the thread ending.
    reported: bool,
}

impl FarSide {
    /// Opens process loopback of everything except Utter on its own thread. `measured` is a
    /// rate this capture was found to deliver at instead of 48 kHz.
    pub(crate) fn start(measured: Option<&MeasuredRate>) -> Result<Self, AudioError> {
        let mut rate = FORMAT_RATE as f64;
        if let Some(m) = measured
            && m.device_key == DEVICE_KEY
            && m.reported == rate
        {
            rate = m.actual;
        }
        let (writer, reader) = block_ring(rate, RING_SECONDS);
        let shared = Arc::new(Shared::default());
        let writer = Writer {
            writer,
            ns_per_frame: 1e9 / rate,
            end_ns: 0,
            pump_max_frames: (rate * PUMP_MAX_SECONDS) as usize,
            shared: Arc::clone(&shared),
        };
        let (opened, open_result) = mpsc::sync_channel(1);
        let thread = thread::Builder::new()
            .name("Utter far side".to_owned())
            .spawn(move || capture_thread(writer, opened))
            .map_err(|e| {
                AudioError::SystemAudio(format!("could not record {DEVICE_NAME} (thread: {e})"))
            })?;
        match open_result.recv_timeout(OPEN_TIMEOUT) {
            Ok(Ok(())) => {}
            Ok(Err(e)) => {
                let _ = thread.join();
                return Err(e);
            }
            Err(RecvTimeoutError::Timeout) => {
                // The thread ends on its own once opening returns and finds no one waiting.
                shared.stop.store(true, Ordering::Release);
                return Err(AudioError::SystemAudio(format!(
                    "could not record {DEVICE_NAME} (process loopback did not open within {} s)",
                    OPEN_TIMEOUT.as_secs()
                )));
            }
            Err(RecvTimeoutError::Disconnected) => {
                let _ = thread.join();
                return Err(AudioError::SystemAudio(format!(
                    "could not record {DEVICE_NAME} (the capture thread ended while opening)"
                )));
            }
        }
        tracing::info!(rate, "process loopback started");
        Ok(Self {
            rate,
            reader,
            shared,
            thread: Some(thread),
            reported: false,
        })
    }

    pub(crate) fn rate(&self) -> f64 {
        self.rate
    }

    pub(crate) fn device(&self) -> &str {
        DEVICE_NAME
    }

    pub(crate) fn device_key(&self) -> &str {
        DEVICE_KEY
    }

    pub(crate) fn drain(&mut self, f: &mut dyn FnMut(Block<'_>)) {
        self.reader.drain(f);
    }

    pub(crate) fn take_dropped(&self) -> u64 {
        self.reader.take_dropped() + self.shared.oversized.swap(0, Ordering::Relaxed)
    }

    /// Why the capture must be rebuilt now: its thread ended on a read error, or ended at all.
    pub(crate) fn change(&mut self) -> Option<String> {
        if self.reported
            || self.shared.stop.load(Ordering::Acquire)
            || !self.shared.ended.load(Ordering::Acquire)
        {
            return None;
        }
        self.reported = true;
        Some(match self.shared.failed.load(Ordering::Relaxed) {
            0 => format!("{DEVICE_NAME} stopped (its capture ended)"),
            code => format!("{DEVICE_NAME} stopped (WASAPI error 0x{code:08X})"),
        })
    }

    /// Stops and joins the capture thread, so the last drain sees every packet.
    pub(crate) fn stop(&mut self) {
        self.shared.stop.store(true, Ordering::Release);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
            let per_second = self.rate.max(1.0);
            tracing::info!(
                padded_s = self.shared.padded.load(Ordering::Relaxed) as f64 / per_second,
                trimmed_s = self.shared.trimmed.load(Ordering::Relaxed) as f64 / per_second,
                discontinuities = self.shared.discontinuities.load(Ordering::Relaxed),
                "process loopback stopped"
            );
        }
    }
}

impl Drop for FarSide {
    fn drop(&mut self) {
        self.stop();
    }
}
