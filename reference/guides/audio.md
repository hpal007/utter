# Audio

## Purpose

How Utter gets sound in and into the models: the microphone on both OSes, the far side of a call (Core Audio process tap on macOS, WASAPI process loopback on Windows), one format (16 kHz mono `f32`), resampling, echo cancelling, VAD, real-time thread rules, WAV, and one clock for both halves of a call. APIs were checked against the vendored source at the pinned version; anything not checked there is marked **unverified**. The code and `reference/vendor/` are the truth; this guide is the map.

## Pinned versions

| Crate / source | Version | Vendored at | For |
|---|---|---|---|
| `cpal` | 0.18.2 | [`../vendor/audio/cpal/`](../vendor/audio/cpal/) | Microphone, both OSes |
| `wasapi` (wasapi-rs) | 0.28.0 (0.25.0 fixed RUSTSEC-2026-0332, `WaveFormat::parse` reading past a `WAVEFORMATEX`; 0.27.0 takes `Copy` enums by value, adds a session GUID to `initialize_client`, and writes zeros for a `silent` packet; 0.28.0 makes `deinitialize` unsafe: call it only after a successful `initialize_*` on the same thread, with every COM object already dropped) | [`../vendor/audio/wasapi-rs/`](../vendor/audio/wasapi-rs/) | Windows process loopback |
| Microsoft ApplicationLoopback sample | `main` | [`../vendor/audio/windows-classic-samples-loopback/`](../vendor/audio/windows-classic-samples-loopback/Samples/ApplicationLoopback/) | Reference for process loopback |
| `objc2-core-audio`, `-core-audio-types`, `-core-foundation` | 0.3.2 | not vendored; used by cpal's [`loopback.rs`](../vendor/audio/cpal/src/host/coreaudio/macos/loopback.rs) | macOS process tap |
| `block2` | with objc2 0.6.5 | [`README.md`](../vendor/macos/objc2/crates/block2/README.md) | The tap's IO block, listener blocks |
| `rubato` | 5.2.0 | [`../vendor/audio/rubato/`](../vendor/audio/rubato/) | Resampling to 16 kHz |
| webrtc-audio-processing (freedesktop source) | 2.1 | built into `vendor/webrtc-aec/` by `tools/fetch_aec.py`; the crate ([`../vendor/audio/webrtc-audio-processing/`](../vendor/audio/webrtc-audio-processing/)) is not used: it needs bindgen and libclang and works on float frames | AEC3 for meetings |
| `cc` | 1.14.0 | [`../vendor/audio/cc-rs/`](../vendor/audio/cc-rs/) | Compiles the AEC3 shim |
| `hound` | 3.5.1 | [`../vendor/audio/hound/`](../vendor/audio/hound/) | WAV |
| `sherpa-onnx` | 2.0.3 | [`rust/`](../vendor/speech/sherpa-onnx/sherpa-onnx/rust/) | Silero VAD wrapper (and ASR) |
| Silero VAD card | v6.2.3 | [`README.md`](../vendor/audio/silero-vad/README.md) | Model facts |
| `rtrb` | 0.4.1 | not vendored; API as Handy v0.9.8 uses it ([`recorder.rs`](../vendor/reference-apps/handy/src-tauri/src/audio_toolkit/audio/recorder.rs)) | Lock-free audio handoff |

Handy pins cpal 0.16 and rubato 0.16 ([`Cargo.toml`](../vendor/reference-apps/handy/src-tauri/Cargo.toml)): use it for structure only.

## How Utter does it

Split ([stack.md](stack.md)): device capture in `utter-platform::meeting` (one `#[cfg]` module per OS), AEC and VAD in `utter-engines` (`aec`, `vad`), pure logic (`HalfTimeline`, `DeliveredRate`, `EchoPairing`, `CaptureLog`, the record, speech segmentation) in `utter_core::meetings`, with their tests. Flow: callback averages to mono and copies into an `rtrb` ring, then pushes one stamp per cycle to a second ring → one `utter-meeting` worker places each half on the clock, resamples, fills gaps, writes the far side, pairs and cancels the mic, writes it. WAV header repair is not built.

- Capture rules (`utter_core::meetings::capture_rules`): a capture with no buffer for 2 s has stalled; a lost stream is tried again at once, then after 2, 5, 10 and 30 s, then every 30 s; a new default input is tried at once, by a microphone opened as the default. The microphone is the one `microphone` names, as for dictation; the built-in one or a chosen one is held, never moved to a new default. A lost one opened again counts as back at its first sound, with 8 s to bring one, so the warning stays and the gap runs on meanwhile. The built-in one held is opened again on itself when lost; a chosen one not connected at Record, or lost during the call, has the built-in one stand in, and is opened beside it once listed again (`ChosenMicReturn`: 5 s after the loss or a failed try, 8 s to deliver), taking over at its first sound. Dictation's `MicCapture::start` stands in the same way for a take (`audio::open_or_stand_in`).
- Permissions: Microphone (`NSMicrophoneUsageDescription`, `com.apple.security.device.audio-input`). The far side's `NSAudioCaptureUsageDescription` is in Info.plist, but an unsigned tool with no grants has captured real tap audio, while [Apple](../vendor/macos/apple-docs/coreaudio__capturing-system-audio-with-core-audio-taps.md) says the first recording asks. Keep the key, expect no prompt, handle a refusal.

### Microphone, both OSes: cpal 0.18.2

Decision: cpal, opened at the device's own default config, converted in our code. Persist the choice as `device.id()?.to_string()`, restore with `host.device_by_id(&s.parse()?)` ([`record_wav.rs`](../vendor/audio/cpal/examples/record_wav.rs)). Signatures: [`traits.rs`](../vendor/audio/cpal/src/traits.rs), [`lib.rs`](../vendor/audio/cpal/src/lib.rs), [`sample_format.rs`](../vendor/audio/cpal/src/sample_format.rs). Changes since the tutorials ([CHANGELOG](../vendor/audio/cpal/CHANGELOG.md)):

| Old (≤ 0.16, Handy) | 0.18.2 |
|---|---|
| `SampleRate(u32)`, `.0` | `SampleRate` is `u32` (0.17) |
| `device.name()` | removed; `to_string()` / `description()?`; stable `device.id()?` |
| per-operation error enums | one `cpal::Error`, `.kind() -> ErrorKind` ([error.rs](../vendor/audio/cpal/src/error.rs)) |
| `build_input_stream(&config, ...)` | takes `StreamConfig` by value |
| CoreAudio streams start on build | nothing starts until `stream.play()` |
| default rate backend-dependent | prefers 48 kHz then 44.1 kHz; format may be `I32` or `I24` |
| `StreamError::DeviceNotAvailable` | `ErrorKind::{DeviceNotAvailable, StreamInvalidated, DeviceChanged, Xrun, PermissionDenied, ...}` |

```rust
let supported = device.default_input_config()?;   // the device's own rate and format
let config: StreamConfig = supported.config();     // passed by value in 0.18
// match supported.sample_format(): F32, I16, I24 (cpal::I24), I32; else ErrorKind::UnsupportedConfig
let stream = device.build_input_stream::<T, _, _>(config,
    move |data: &[T], info: &cpal::InputCallbackInfo| { /* stamp: info.timestamp().capture.as_nanos() */ },
    move |_e: cpal::Error| failed.store(true, Ordering::Release), None)?;
stream.play()?;                                    // 0.18: required on every backend
```

| Event | macOS (CoreAudio) | Windows (WASAPI) |
|---|---|---|
| Default input changes | nothing; input streams are not rerouted ([`device.rs`](../vendor/audio/cpal/src/host/coreaudio/macos/device.rs)) | `StreamInvalidated` (new default) or `DeviceNotAvailable` (none); never rebinds ([`stream.rs`](../vendor/audio/cpal/src/host/wasapi/stream.rs)), so rebuild. Only a stream opened on the default input is told; one opened on a specific device is not watched (`default_device_monitor` in [`device.rs`](../vendor/audio/cpal/src/host/wasapi/device.rs)) |
| Device unplugged | `DeviceNotAvailable` from `DeviceIsAlive`; cpal pauses the stream ([`macos/mod.rs`](../vendor/audio/cpal/src/host/coreaudio/macos/mod.rs)) | `DeviceNotAvailable`; drop/play/pause no longer panic (0.18.2) |
| Nominal rate changes (AirPods to call profile) | `StreamInvalidated` | not listed |
| Glitch | `Xrun` | `Xrun` on capture discontinuity |
| Response, both OSes | `DeviceNotAvailable` / `StreamInvalidated` = rebuild on the current default; keep the 1 s watchdog (no buffer for 2 s → rebuild); the timeline fills the gap | same |

### Far side on macOS: own Core Audio process tap

Decision: our own tap over `objc2-core-audio`, rebuilt on a new default output, device loss, a tap format or nominal-rate change, or a measured rate 5% off (`DeliveredRate`); take the verified objc2 calls from cpal's [`loopback.rs`](../vendor/audio/cpal/src/host/coreaudio/macos/loopback.rs) (`CATapDescription::initWithProcesses_andDeviceUID_withStream`, `setMuteBehavior(CATapMuteBehavior::Unmuted)`, `setPrivate(true)`, `setExclusive(true)` = the list means "exclude", `AudioHardwareCreateProcessTap(Some(&desc), out_ptr)`, UID from `desc.UUID().UUIDString()`, aggregate `CFMutableDictionary` with `kAudioAggregateDeviceTapListKey`, `kAudioSubTapDriftCompensationKey`, `kAudioAggregateDeviceTapAutoStartKey`). Do not use cpal's loopback itself: it taps every process, binds one device UID with no default-output listener, reads through an AudioUnit, and has no `DeliveredRate`.

1. Own process objects: `kAudioHardwarePropertyProcessObjectList`, keep those whose `kAudioProcessPropertyPID` is `std::process::id()`, and WebKit's player of our web views (bundle id `com.apple.WebKit.GPU`, the same for every app, so also the same `responsibility_get_pid_responsible_for_pid`, a call Apple does not document): a meeting played in the window during a call comes from there (measured on macOS 27.3). A new one during a recording rebuilds the tap.
2. Stereo global tap excluding them (objc2 name `initStereoGlobalTapButExcludeProcesses` **unverified**), private, `Unmuted`; `AudioHardwareCreateProcessTap` (macOS 14.2, [Apple](../vendor/macos/apple-docs/coreaudio__audiohardwarecreateprocesstap.md)).
3. Aggregate: fresh UID per capture, main sub-device = default output UID, private, not stacked, one tap entry with drift compensation ([Apple](../vendor/macos/apple-docs/coreaudio__audiohardwarecreateaggregatedevice.md)).
4. Format from `kAudioTapPropertyFormat`; refuse anything but float32 PCM.
5. `AudioDeviceCreateIOProcIDWithBlock`, queue `None` (runs on the IO thread, [Apple](../vendor/macos/apple-docs/coreaudio__audiodevicecreateioprocidwithblock.md)); read only `inInputData` and `inInputTime` ([`AudioDeviceIOProc`](../vendor/macos/apple-docs/coreaudio__audiodeviceioproc.md)). Its objc2 signature is **unverified**; `AudioDeviceCreateIOProcID` with a client-data pointer avoids blocks.
6. `AudioDeviceStart`; listeners (`AudioObjectAddPropertyListenerBlock`) on default output, `DeviceIsAlive`, `NominalSampleRate`, `kAudioTapPropertyFormat`, each only posting to the control thread.
7. Teardown in one `Drop`: `AudioDeviceStop`, `AudioDeviceDestroyIOProcID`, drain, `AudioHardwareDestroyAggregateDevice`, `AudioHardwareDestroyProcessTap`.
8. Host time: `inInputTime.mHostTime` when `kAudioTimeStampHostTimeValid`, via `mach_timebase_info` to ns as cpal does ([`coreaudio/mod.rs`](../vendor/audio/cpal/src/host/coreaudio/mod.rs) `host_time_to_stream_instant`); `mSampleTime` finds dropped cycles. Info.plist: `NSMicrophoneUsageDescription`, `NSAudioCaptureUsageDescription`; entitlement `com.apple.security.device.audio-input` ([Apple](../vendor/macos/apple-docs/bundleresources__entitlements__com.apple.security.device.audio-input.md)); no Screen Recording. Tap needs macOS 14.2; cpal's CHANGELOG puts its own loopback later than 14.6.

### Far side on Windows: WASAPI process loopback

Decision: process loopback excluding Utter's own tree (all apps, all endpoints, not us), on a dedicated MTA thread; we choose the format. It is not tied to an endpoint (sample README), so a headset switch should need no rebuild (to measure). Event-driven loopback works from Windows 10 1703 ([Loopback Recording](../vendor/windows/win32-docs/desktop-src/CoreAudio/loopback-recording.md)); wait with a timeout and drain every packet per wake. Checked against [`api.rs`](../vendor/audio/wasapi-rs/src/api.rs) and [`record_application.rs`](../vendor/audio/wasapi-rs/examples/record_application.rs); `autoconvert: true` sets `AUTOCONVERTPCM | SRC_DEFAULT_QUALITY`.

```rust
initialize_mta().ok()?;                      // this thread only, never Tauri's main (STA) thread
// false = PROCESS_LOOPBACK_MODE_EXCLUDE_TARGET_PROCESS_TREE, despite the doc comment
let mut client = AudioClient::new_application_loopback_client(std::process::id(), false)?;
let format = WaveFormat::new(32, 32, SampleType::Float, 48_000, 2, None); // no GetMixFormat here
let mode = StreamMode::EventsShared { autoconvert: true, buffer_duration_hns: 0 };
client.initialize_client(&format, Direction::Capture, mode, None)?; // None: no session GUID
// loop: event.wait_for_event(20) (timeout is normal); drain while get_next_packet_size()? > 0
// read_from_device(&mut bytes) -> (frames, BufferInfo{flags.silent, timestamp (100 ns QPC), index}); silent → zeros
```

- Minimum build: 20438 per the [API ref](../vendor/windows/win32-api-ref/sdk-api-src/content/mmdeviceapi/nf-mmdeviceapi-activateaudiointerfaceasync.md), 20348 per the sample [README](../vendor/audio/windows-classic-samples-loopback/Samples/ApplicationLoopback/README.md); Windows 10 22H2 (19045) lacks it, Windows 11 has it.
- Windows 10 fallback would be endpoint loopback (`DeviceEnumerator::new()?.get_default_device(Direction::Render)?.get_iaudioclient()?`, `get_mixformat()`, `initialize_client(.., Direction::Capture, ..)`; wasapi-rs adds `AUDCLNT_STREAMFLAGS_LOOPBACK`); it includes our own sounds, is tied to one endpoint, and needs rebuilding on default-render change ([`device_notifications.rs`](../vendor/audio/wasapi-rs/examples/device_notifications.rs)). Supporting Windows 10 is an ADR, not a silent fallback.
- Ask 48 kHz stereo `f32` and downmix/resample in our code, same path as the Mac; Windows' own matrixing to 16 kHz mono is unmeasured.

### Format and resampling: rubato 5.2.0

Everything ends as 16 kHz mono `f32`; kept files are 16 kHz mono 16-bit PCM WAV (`mic-<stamp>.wav`, `system-<stamp>.wav`), in `meetings/` beside their `<stamp>.meeting.json` record. Downmix by averaging before resampling (interleaved from cpal/WASAPI; the Mac tap may deliver one buffer per channel, take the tap's buffers from the end of the list); one resampler per half for the life of a capture, recreated at a rebuild after flushing its tail.

| Job | Resampler |
|---|---|
| Live capture, device rate → 16 kHz | `Fft::<f32>::new(in_rate, 16_000, 1024, 1, FixedSync::Input)` + `process_into_buffer` (no allocation, README "Real-time considerations") |
| Whole file or clip in memory | `Fft` + `process_all()` / `process_all_into_buffer()` (trims the delay itself) |
| Drift correction between clocks | `Async::new_sinc` / `new_poly` + `set_resample_ratio_relative`; not needed now (drift is logged, not corrected) |

rubato 5 takes `audioadapter` buffers; use the re-export `rubato::audioadapter_buffers` so versions match. Sources: [`synchro.rs`](../vendor/audio/rubato/src/synchro.rs), [`lib.rs`](../vendor/audio/rubato/src/lib.rs), [`process_raw.rs`](../vendor/audio/rubato/examples/process_raw.rs). `InterleavedSlice::new`'s error type is in the unvendored `audioadapter-buffers` (**unverified**; use `anyhow` at this edge).

```rust
let mut rs = Fft::<f32>::new(rate, 16_000, 1024, 1, FixedSync::Input)?;
let mut out = vec![0.0f32; rs.output_frames_max()];
let mut to_trim = rs.output_delay();                       // drop once
let need = rs.input_frames_next();
let input = InterleavedSlice::new(&chunk[..need], 1, need)?;
let cap = out.len();
let mut output = InterleavedSlice::new_mut(&mut out, 1, cap)?;
let written = rs.process_into_buffer(&input, &mut output, None)?.1;
// emit out[skip..written] where skip = to_trim.min(written); to_trim -= skip
// flush at rebuild/Stop: Some(&Indexing::new().partial_len(0)) with silence chunks
```

### Echo cancelling for meetings: webrtc-audio-processing 2.1.0

Decision: a C shim ([`native/webrtc-aec/`](../../native/webrtc-aec/utter_aec.h)) over the 2.1 release, built by [`tools/fetch_aec.py`](../../tools/fetch_aec.py) (meson 1.12.1 and ninja 1.13.2 wheels pinned by SHA-256 in a venv, `--buildtype=release --default-library=static --force-fallback-for=abseil-cpp`; Windows adds `--vsenv -Db_vscrt=mt`) and compiled and linked by `crates/utter-engines/build.rs`; `utter_engines::aec::EchoCanceller`: 16 kHz mono, 160-sample `i16` frames, far side as render, raw mic as capture, AEC and high-pass on, NS and AGC off, one per call on the recorder's thread. Until the far side has had 5 s of audio and then a 0.5 s pause, a second AEC3 with `filter.use_linear_filter = false` cleans the mic, as the main one lets echo through in bursts while its linear filter converges. Stats (`utter_aec_stats`): `delay_ms` is AEC3's render buffer delay in 4 ms blocks (`aec3/block_processor.cc`), not the acoustic delay; ERL and ERLE come from `aec3/echo_remover.cc` (full-band ERLE estimate). On a synthetic 40 ms echo: 21 dB measured drop, `delay_ms` 16, ERLE 0.2 dB, so the recorder also logs the measured drop over frames with far-side audio. A frame AEC3 refuses is written with its echo and goes into `CaptureLog` (`EchoRefused`, then `EchoResumed` once it takes frames again): the record's echo stage says from when and why, and is `failed` when it never took them again. The written half is the cleaned mic, so every 10 s the recorder also logs `meeting mic level`: the raw mic's quiet between words (10th percentile of 10 ms frames), its loud end (95th percentile, the far side's echo included) and your voice (95th percentile of the frames with no far side heard, above -60 dB) before AEC3, the cleaned loud end after it, and the share of frames with the far side heard; Stop logs the whole call's raw quiet and voice on `meeting halves` and shows them in the recording's lines. macOS Voice-Processing I/O was turned down: it ducks every other app, the call included (-30 dB by default, -8 dB at least). The crate route below was not taken. While WhatsApp or FaceTime holds the built-in mic for its call, every other app hears it 20 to 45 dB quieter, room noise and voice alike (seen on both Macs; Teams, which does its own processing, and a call on AirPods leave it alone), and speech that quiet goes mostly unrecognised. So the recorder's `MicBoost` reads the raw mic's noise floor (10th percentile of 10 ms frames, digital silence left out) and, while it is below -72 dB, raises your side before AEC3 until the floor is near -60 dB, by at most 30 dB, moving 5 dB a second, with no sample above 30 000. On three recorded calls this took the recognised words from 12, 2 and 5 to 31, 7 and 17. The boost holds steady, since a gain that moves before AEC3 is an echo path that moves. The first version read the floor over the last 2 s of every frame, so the far side's echo and any sentence over 2 s lifted it past the release point: on a 27-min WhatsApp call of 17 Nov it stopped and started 118 times, AEC3 cut the echo by 4.5 dB, and your side carried the far side's words (65 taken out afterwards) and lines in made-up languages. Now the floor is read only from frames with the far side silent for 300 ms, over the last 10 s of them; the boost holds while the far side plays, and stops only after the floor stays above -66 dB for 5 s. A microphone whose voice's loud end (95th percentile) passes -30 dB is not turned down and is never boosted: AirPods' own noise suppression leaves a floor near -72 dB with a voice at -15 dB. A new microphone starts the reading over.

The original plan, kept for reference: AEC3 at 16 kHz mono, 10 ms (160-sample) frames, far side as render, raw mic as capture, AEC and high-pass on, NS and AGC off; one `Processor` per call (`Send + Sync`, `&self` methods) on its own worker thread.

```rust
let aec = Processor::new(16_000)?;                 // num_samples_per_frame() == 160
aec.set_config(Config {
    echo_canceller: Some(EchoCanceller::Full { stream_delay_ms: None }), // own delay estimator
    high_pass_filter: Some(HighPassFilter { apply_in_full_band: true }),  // field list unverified
    noise_suppression: None, gain_controller: None, ..Default::default()
});
aec.analyze_render_frame([&far[..]])?;            // speaker frame n first
aec.process_capture_frame([&mut mic[..]])?;       // then mic frame n, cleaned in place
let stats = aec.get_stats();                      // log delay_ms and ERLE per call
```

Checked against [`lib.rs`](../vendor/audio/webrtc-audio-processing/src/lib.rs), [`config.rs`](../vendor/audio/webrtc-audio-processing/src/config.rs), [`stats.rs`](../vendor/audio/webrtc-audio-processing/src/stats.rs). Config structs live in unvendored `-config`: whether `HighPassFilter` has more fields or a `Default`, and what `Config::default()` enables, is **unverified**; set every field. Port `EchoPairing` as is: speaker *n* before mic *n*, late speaker audio dropped, mic waits at most 1 s, at most 2 s of speaker waits ahead. Log delay and ERLE per call. Build ([`build.rs`](../vendor/audio/webrtc-audio-processing/webrtc-audio-processing-sys/build.rs)): no features = system `webrtc-audio-processing-2` via pkg-config; `bundled` = `cp -a` (Unix `cp`), meson + ninja (network first time for abseil 20240722 unless pkg-config finds `absl_base`), `nm --defined-only --format=posix` + `rust-objcopy --redefine-sym` (`v2_` prefix; `rustup component add llvm-tools`), `cc` with `-std=c++17` (MSVC wants `/std:c++17`, defaults to C++14: **unverified** whether it compiles), `bindgen` (libclang, `LIBCLANG_PATH` on Windows), links `static=webrtc-audio-processing-2` and `absl_strings` (names under MSVC **unverified**). Plan: a patched `-sys` build script via `[patch.crates-io]` adding the meson flags above, with meson/ninja from a pinned Python venv and LLVM on Windows; if too costly, a small C shim built by our own script (what was done).

### Voice activity detection

Decision: our own segments, not sherpa's. Our sherpa-onnx patch (r3) adds `SherpaOnnxCreateSileroVadProbability` and its Compute, Reset and Destroy, Silero's probability for one 64 + 512-sample window; `utter_engines::vad::SileroVad` combines the eight windows of each 4,096-sample chunk by noisy-OR, as FluidAudio's `silero-vad-unified-256ms-v6.2.1` model does (read from its `model.mil`), and `utter_core::meetings::speech::segment_speech` is FluidAudio's segmentation with these settings (speech at 0.85, ended by 0.75 s below 0.70, 0.1 s padding, split over 14 s where it falls to 0.7, 0.15 s minimum). The model is Silero v6.2.1's `silero_vad.onnx` (SHA-256 `1a153a22…`, the same file at v6.2.3), downloaded from Settings ▸ Meetings. The live view scores each side with it too, a chunk at a time as the audio comes (`vad::SileroStream`), and follows the same start and end (`speech::SpeechFollower`) to turn its first-word allowance on only while that side speaks. While a side is silent and no line is being read, its audio is not given to the model at all (a muted mic, a quiet far side): the last 2 s is held back and given before the next speech, so a pause still reads as one, the rest is skipped, and each line's word times put the skipped silence back (`asr::OnlineLive`). The speech model's ONNX Runtime threads do not spin while idle (`session.intra_op.allow_spinning=0`, read by sherpa-onnx from a `SessionConfig.` file named in the provider string), since a 1.12 s chunk at a time leaves them idle most of a call.

The original plan, not taken: sherpa-onnx's Silero wrapper (`VoiceActivityDetector`, `SileroVadModelConfig`, [`vad.rs`](../vendor/speech/sherpa-onnx/sherpa-onnx/rust/sherpa-onnx/src/vad.rs)), since sherpa-onnx is already the speech stack and shares ONNX Runtime. Silero takes 16 kHz (or 8 kHz) mono `f32` ([card](../vendor/audio/silero-vad/README.md)); `window_size = 512` at 16 kHz per [`c-api.h`](../vendor/speech/sherpa-onnx/sherpa-onnx/c-api/c-api.h) and the [Rust example](../vendor/speech/sherpa-onnx/rust-api-examples/examples/silero_vad_remove_silence.rs). It gives segments (`front()`, `pop()`, `flush()`) with one `threshold` and `min_silence_duration`, not the two thresholds above; whether sherpa's C++ applies a lower end threshold is **unverified**. If its segments differ on the fixtures, run `silero_vad.onnx` through `ort` with the settings above. Details: [speech.md](speech.md).

### Real-time thread rules

Applies to cpal data and error callbacks, the tap's IO block, Core Audio listener blocks that can fire on the IO thread, and the inner WASAPI read loop: no allocation, no locks (`try_lock` included), no logging, no Tauri `emit`, no blocking or allocating channel, no I/O, no `drop` that frees, no `unwrap` that can fail. Errors: set an atomic, log and rebuild on the control thread (as Handy, [`recorder.rs`](../vendor/reference-apps/handy/src-tauri/src/audio_toolkit/audio/recorder.rs)). Handoff: `rtrb` 0.4.1 SPSC ring, sized before `play()` (e.g. 2 s at the device rate). The callback checks `slots()` on both rings, else counts the cycle as dropped and returns; writes the averaged mono frames with `write_chunk_uninit(frames)` + `fill_from_iter`; then pushes one `Stamp { frames, host_ns }` to a second ring, after its samples. Handy uses `RingBuffer::new`, `slots`, `write_chunk_uninit` + `fill_from_iter`, `read_chunk`, `as_slices`, `commit_all`; `Producer::push` is **unverified** (not vendored, check its docs). `ringbuf` 0.5.3 is the alternative; one crate, not both.

### WAV: hound 3.5.1

`WavSpec { channels: 1, sample_rate: 16_000, bits_per_sample: 16, sample_format: Int }`; samples as `(x.clamp(-1.0, 1.0) * i16::MAX as f32).round() as i16`; `flush()` about once a second (rewrites the header, [`write.rs`](../vendor/audio/hound/src/write.rs)), `finalize()` at Stop, on a writer thread. hound's reader trusts the header length ([`read.rs`](../vendor/audio/hound/src/read.rs)), so a file left by a crash needs its header repaired before it is read. Data length is `u32`: 4 GiB, about 37 h at 16 kHz mono Int16. Fixtures: `WavReader::open(path)?`, `samples::<i16>()`.

**A call recorded again after a restart** (`utter_core::meetings::continued`, `src-tauri/src/meeting_continue.rs`): at Record, when the newest meeting was kept by a quit (not by Stop), with the same call app, ended at most 10 minutes before, and the same calendar series when both have one, the new recording continues it. At Stop each of its halves is written after the first part's, past silence for the time Utter was off (a capture gap on both halves, "Utter was restarted"), into a `.joining` file that replaces the first part's only once both halves are written; its live lines, notes, dictated spans, window spans and gaps move by that offset, and its own files are deleted. The echo stage says how both parts went (`MeetingStageRun::echo_continued`): failed when the later part is. Nothing is joined if any of it fails, and the overlay's Keep or Discard question is not asked of a joined part. A first part left by a crash is not continued: its halves need their header repaired first.

### Clock alignment of the two halves

`HalfTimeline`, `DeliveredRate`, `EchoPairing`: sample zero of both halves is one host time at Record; buffers placed by host time; a half padded to its first sample; gaps found by device sample count within a capture (1 ms tolerance), by host clock across captures (15 ms); silence fills both before the fan-out. Each half is also held to the host clock as a whole: once lost cycles too short to be a gap, or a device clock's drift, put it 40 ms behind it is filled, 40 ms ahead it is trimmed. `DeliveredRate` acts only when two 2 s windows in a row agree on a wrong rate, a window counted by frames alone is dropped when audio was lost in it, and the capture is then read at the measured rate at once (no silence is computed from its frames); devices are opened on a thread of their own, so a slow open never holds the worker past a ring's 4 s. cpal says `StreamInstant` origins may differ between streams ([`timestamp.rs`](../vendor/audio/cpal/src/timestamp.rs)) though its table names these system clocks; check at start-up (first stamp seconds away from now → the recording says so). Windows silence pump: after each wait with no packet, write silence up to `now - margin` (about 50 ms, to measure) so AEC and live window are not held by the 1 s pairing wait; a packet for time already written is dropped and counted.

| | macOS | Windows |
|---|---|---|
| Host clock | `mach_absolute_time` → ns via `mach_timebase_info` | `QueryPerformanceCounter` → ns |
| Mic stamp | cpal `info.timestamp().capture` (callback host time minus buffer and latency, [`device.rs`](../vendor/audio/cpal/src/host/coreaudio/macos/device.rs)) | cpal `capture` from `GetBuffer`'s QPC position ([`stream.rs`](../vendor/audio/cpal/src/host/wasapi/stream.rs)) |
| Far-side stamp | tap `inInputTime.mHostTime` (+ `mSampleTime`) | `BufferInfo.timestamp` × 100 (+ `index`) |

## Pitfalls

- Opening the mic at 16 kHz → cpal on macOS sets the shared device's physical format or nominal rate (`set_physical_format`, `set_sample_rate` in [`device.rs`](../vendor/audio/cpal/src/host/coreaudio/macos/device.rs)), hitting the call app; open at `default_input_config()`, resample ourselves.
- Assuming the default config is `f32` → 0.18 may give `I32`/`I24` ([CHANGELOG](../vendor/audio/cpal/CHANGELOG.md)); match every accepted format.
- Asking cpal which microphone is built in on macOS → `description()` sets no interface type there but `Aggregate`; read Core Audio's `kAudioDevicePropertyTransportType` (`kAudioDeviceTransportTypeBuiltIn`) and match the UID to `device.id()`. On Windows cpal gives `InterfaceType::BuiltIn` for `HDAUDIO` devices.
- Expecting cpal to follow the default mic on macOS → it does not for input; listen to `kAudioHardwarePropertyDefaultInputDevice` yourself (objc2-core-audio).
- Treating Windows `DeviceChanged` as "still running" → 0.18.2 reports `StreamInvalidated` because WASAPI never rebinds; rebuild.
- Opening the microphone or the output at the key press on Windows → 0.8 to 1.6 s for the microphone and 0.5 to 1 s for the output on an AMD laptop, so the sound came late and the first words were lost. Both are built ahead and only started (`IAudioClient::Start`) for a dictation (`audio::ReadyMic`, `sounds`); an open stream that is not started captures nothing. A device pinned by id reports that it went only once started, so a ready one that fails is opened afresh.
- Rebuilding inside the error callback → it runs on the real-time thread (xrun) or a monitor thread the `Stream` owns ([`macos/mod.rs`](../vendor/audio/cpal/src/host/coreaudio/macos/mod.rs)); set a flag, rebuild on the control thread.
- Copying Handy's cpal 0.16 / rubato 0.16 code → does not compile (`SampleRate(..)`, `name()`, `FftFixedIn`, `process(&[&buf]) -> Vec<Vec<_>>`).
- Downmixing by first channel or by a converter → `AVAudioConverter` 2→1 is known to lose the right channel; average by hand, test with 440 Hz left / 880 Hz right, both at half amplitude.
- Averaging 5.1/7.1 endpoint-loopback channels → a centre-only voice drops by the channel count; ask stereo with `autoconvert` there.
- Bluetooth hands-free → mic opens at 16 or 8 kHz and output drops too; read the rate from the stream config at every (re)open, never cache it; 8 kHz upsampled has nothing above 4 kHz.
- Passing PIDs to `CATapDescription` → it takes Core Audio process object IDs; map via the process object list.
- Reading the aggregate's first input stream format → extra device input streams (4 to 6 channels) precede the tap's; read `kAudioTapPropertyFormat`, take the last buffers.
- Trusting the tap's reported rate on Bluetooth → AirPods in a call report 48 kHz and deliver 24 kHz (double pitch, the halves out of step), and a tap opened at the remembered 24 kHz delivers 48 kHz once the call ends; hold each new capture's first half second until `FirstRate` reads its rate, then keep `DeliveredRate` for later changes.
- Removing a Core Audio listener from its own callback, or on another thread → add and remove on one thread (cpal uses a dedicated thread, [`macos/mod.rs`](../vendor/audio/cpal/src/host/coreaudio/macos/mod.rs)).
- Reading wasapi-rs `include_tree` by its doc comment → `false` excludes the target tree (code in [`api.rs`](../vendor/audio/wasapi-rs/src/api.rs), same as Microsoft's [`LoopbackCapture.cpp`](../vendor/audio/windows-classic-samples-loopback/Samples/ApplicationLoopback/cpp/LoopbackCapture.cpp)); `true` with our PID records only Utter.
- Process loopback on Windows 10 → activation fails below 20348/20438; detect the build and say so, no silent fallback.
- Calling wasapi on the Tauri main thread → it is STA and must stay responsive; activation blocks on a condvar until an MTA worker completes it (cpal inits STA on its own threads, [`com.rs`](../vendor/audio/cpal/src/host/com.rs)).
- Copying a packet flagged `silent` → since 0.27.0 `read_from_device` writes zeros in its place ([`api.rs`](../vendor/audio/wasapi-rs/src/api.rs)); before, it copied regardless. On `timestamp_error` / `data_discontinuity`, place by host clock and count a glitch.
- Calling Windows loopback silence a stall → unlike the Mac tap (a buffer every cycle, so 2 s of nothing is a stall), it may deliver no packets while nothing plays (endpoint case **unverified** here); rebuild only on read errors or a failed wait other than timeout; pump silence.
- Feeding the AEC the far side late or by arrival → 7 dB vs 23 dB echo cut on the same audio; pair by clock position.
- AEC frames not exactly 10 ms → panics (doc comment on `process_capture_frame`; frames are non-interleaved slices). Never in an audio callback: each call allocates a `Vec` of channel pointers (`as_mut_ptrs`).
- Using the `-sys` bundled build as is → no `--buildtype` (meson default is debug) and no abseil fallback, so a Homebrew abseil dylib ships; Windows needs `cp`, `nm`, meson, ninja, libclang and maybe MSVC fixes.
- Turning on Windows' AEC (needs a `Communications` stream, [`aec.rs`](../vendor/audio/wasapi-rs/examples/aec.rs)) → 80% default ducking ([ducking](../vendor/windows/win32-docs/desktop-src/CoreAudio/stream-attenuation.md)), the Voice-Processing I/O problem again; use WebRTC AEC3 on both OSes.
- Forgetting the resampler's delay → output starts with `output_delay()` frames; untrimmed, the half shifts and the AEC pairs wrong samples.
- A new resampler per buffer → loses filter state and clicks.
- sherpa `SileroVadModelConfig::default()` → `threshold` and `window_size` are zero; set every field.
- Dropping part of a callback cycle → a stamp no longer describes its samples; drop whole cycles. Touch the ring's pages before `play()` (Handy writes and reads one chunk) or the first callbacks page-fault.
- No periodic WAV `flush` → a crash leaves a header saying zero samples.
- Offering the tap's aggregate as a microphone → private aggregates are visible inside their own process; filter them.
- UI sounds from the webview → WebKit/WebView2 helper processes are not our process objects and land in the far side unless excluded by who is responsible for them (step 1 above; WebView2 tree membership unmeasured); play start/stop sounds from Rust.

## Open questions to measure

- Does Windows process loopback (exclude own tree) capture new Teams (WebView2), Zoom, WhatsApp desktop and a browser call, and keep capturing when the call moves to a Bluetooth hands-free endpoint mid-call?
- What process loopback delivers while nothing plays (silent packets, `silent`-flagged, or none), and endpoint loopback; sets the silence-pump margin.
- Does the Mac tap ever prompt (`NSAudioCaptureUsageDescription`) for a signed bundle on the shipping macOS, and what a refusal looks like (error or zeros)?
- AEC3 delay and ERLE on Bluetooth output vs built-in speakers (`get_stats()`); does the estimator cover it or must `stream_delay_ms` be set?
- AEC3 CPU, bundled build debug vs release, per OS.
- Clock drift between halves over an hour on Windows.
- Does opening the mic with cpal duck other audio on Windows when the default capture device is also the communications device?
- Bluetooth input rate (8 or 16 kHz) on a Windows test headset, and what the hands-free switch does to the default render device.
- Mic open time per OS and device, logged every take (Handy's grew from about 50 to 600 ms unnoticed).
- Which `silero_vad.onnx` version sherpa-onnx downloads, against the v6.2.3 card.

## Read more

- cpal: [CHANGELOG](../vendor/audio/cpal/CHANGELOG.md), [traits.rs](../vendor/audio/cpal/src/traits.rs), [error.rs](../vendor/audio/cpal/src/error.rs), [timestamp.rs](../vendor/audio/cpal/src/timestamp.rs), [macOS loopback tap](../vendor/audio/cpal/src/host/coreaudio/macos/loopback.rs), [record_wav](../vendor/audio/cpal/examples/record_wav.rs).
- wasapi-rs: [README](../vendor/audio/wasapi-rs/README.md), [api.rs](../vendor/audio/wasapi-rs/src/api.rs), [record_application](../vendor/audio/wasapi-rs/examples/record_application.rs), [device_notifications](../vendor/audio/wasapi-rs/examples/device_notifications.rs).
- Microsoft: [ApplicationLoopback sample](../vendor/audio/windows-classic-samples-loopback/Samples/ApplicationLoopback/), [Loopback Recording](../vendor/windows/win32-docs/desktop-src/CoreAudio/loopback-recording.md), [stream flags](../vendor/windows/win32-docs/desktop-src/CoreAudio/audclnt-streamflags-xxx-constants.md), [buffer flags](../vendor/windows/win32-api-ref/sdk-api-src/content/audioclient/ne-audioclient-_audclnt_bufferflags.md), [`GetBuffer`](../vendor/windows/win32-api-ref/sdk-api-src/content/audioclient/nf-audioclient-iaudiocaptureclient-getbuffer.md), [process loopback params](../vendor/windows/win32-api-ref/sdk-api-src/content/audioclientactivationparams/), [ducking](../vendor/windows/win32-docs/desktop-src/CoreAudio/stream-attenuation.md).
- Apple: [Core Audio taps](../vendor/macos/apple-docs/coreaudio__capturing-system-audio-with-core-audio-taps.md), [`CATapDescription`](../vendor/macos/apple-docs/coreaudio__catapdescription.md), [`NSAudioCaptureUsageDescription`](../vendor/macos/apple-docs/bundleresources__information-property-list__nsaudiocaptureusagedescription.md).
- rubato: [README](../vendor/audio/rubato/README.md). webrtc-audio-processing: [README](../vendor/audio/webrtc-audio-processing/README.md), [`-sys` build.rs](../vendor/audio/webrtc-audio-processing/webrtc-audio-processing-sys/build.rs). hound: [write.rs](../vendor/audio/hound/src/write.rs). Handy (structure only): [recorder.rs](../vendor/reference-apps/handy/src-tauri/src/audio_toolkit/audio/recorder.rs).
- Guides: [speech.md](speech.md) (models), [os-integration.md](os-integration.md) (permissions), [testing.md](testing.md) (audio golden files).
