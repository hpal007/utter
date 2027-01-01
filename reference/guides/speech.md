# Speech: recognition, speech detection, speakers

**Purpose:** how Utter turns 16 kHz mono audio into text and speaker turns on macOS and Windows.
Capture is in [audio.md](audio.md); the text model after recognition in [llm-cleanup.md](llm-cleanup.md).
Facts were checked against the vendored source or the GitHub release API on 2026-10-12; anything not
checked says **unverified**. Vendored code and docs are the truth.

## Pinned versions

| Part | Version | Local source |
|---|---|---|
| `sherpa-onnx` crate (+ `sherpa-onnx-sys`) | 2.0.3 | [rust/sherpa-onnx](../vendor/speech/sherpa-onnx/sherpa-onnx/rust/sherpa-onnx/), [C API header](../vendor/speech/sherpa-onnx/sherpa-onnx/c-api/c-api.h) |
| ONNX Runtime inside sherpa-onnx 2.0.3 | 1.28.2 | [CHANGELOG](../vendor/speech/sherpa-onnx/CHANGELOG.md) |
| `ort` (only for a model sherpa-onnx does not wrap) | 2.0.0-rc.15, ONNX Runtime 1.28 | [docs](../vendor/speech/ort/docs/content/) |
| `hf-hub` | git `main` at 473de94 (README says 1.0.0) | [hf-hub](../vendor/speech/hf-hub/) |
| Model cards / ONNX Runtime docs | fetched 2026-10-12 / gh-pages 935a9bb | [model-cards](../vendor/speech/model-cards/), [onnxruntime-docs](../vendor/speech/onnxruntime-docs/docs/) |

`sherpa-docs` is `k2-fsa/sherpa` `master`, not a release; it can describe models newer than 2.0.3.

## Decisions

- **Only models picked in Settings run**, no silent default or fallback.
  A meeting missing its model, VAD or diarizer fails before reading audio and never downloads; an id no longer
  offered reads as "no model chosen".
- **Dictation and meetings each pick their model**: `model` and `meeting_model` are set on their own; when both
  name the same model, a call shares dictation's copy. Before one is chosen, Utter suggests its own, `tinyasr-utter`
  (`utter_common::suggest`), and never picks one itself.
- **Meetings run Nemotron**, read in Detect (`auto`), unless another is picked. Cohere Transcribe, English only,
  reads English meetings and dictation ([below](#cohere-transcribe)); TinyASR-Utter reads both
  ([below](#tinyasr-utter)). Dictation passes the chosen
  language or `auto`. With Nemotron 3.5, a turn Detect wrote in the wrong alphabet is read again as English in
  stage 5 ([below](#a-meetings-alphabet)), and so is a dictation ([below](#a-dictations-alphabet)).
- **Fix a model problem in the model**, not with a second model or a filter.
- **The first-token blank penalty:** before a read's first token, blank must lead the runner-up by more than
  **4 logits** or the runner-up is written; then plain greedy. Meetings only; dictation 0. An every-step penalty
  wrecked long lines ([below](#the-first-token-blank-penalty)). The live view has it only while Silero hears
  that side speak: on all of a half it made up words from room noise.
- **Nemotron 3 Diarization for the far side's speakers**: it beat pyannote + WeSpeaker + VBx on recorded calls;
  never run it on the mic half.
- **sherpa-onnx is the one runtime**: the official `k2-fsa` crate wraps Nemotron, Cohere Transcribe, Silero and a diarizer
  ([online_asr.rs](../vendor/speech/sherpa-onnx/sherpa-onnx/rust/sherpa-onnx/src/online_asr.rs), [offline_asr.rs](../vendor/speech/sherpa-onnx/sherpa-onnx/rust/sherpa-onnx/src/offline_asr.rs),
  [vad.rs](../vendor/speech/sherpa-onnx/sherpa-onnx/rust/sherpa-onnx/src/vad.rs), [offline_speaker_diarization.rs](../vendor/speech/sherpa-onnx/sherpa-onnx/rust/sherpa-onnx/src/offline_speaker_diarization.rs)).
  Log `version()` and `onnxruntime_version()` ([utils.rs](../vendor/speech/sherpa-onnx/sherpa-onnx/rust/sherpa-onnx/src/utils.rs)) at start-up.
- **Nemotron 3.5 is the multilingual one**; **English only is the English export** (`nemotron-en-1120ms`):
  with it a dictation reads as `en` whatever `language` says, and the stream's language prompt is
  ignored (the model has none). On 60 rebuilt test clips it reads 1.0 % word error rate against 4.0 % for 3.5 in
  English only, no clip worse, silence and noise still empty, at the same speed, so `language = "en"`
  on 3.5 runs it once it is downloaded (`models::for_dictation`). **1,120 ms chunk for dictation and meetings**: half the 560 ms error rate on 60 test clips, and faster. The words heard so far come from the dictation's own stream, once per chunk of the chosen model; they are not shown, only decoded for clean-ahead (`utter_core::dictation::partial::StableTranscript`).
- **Every stream opens on 0.5 s of silence**: opening straight on speech dropped the first word of 42 of 60 clips.
- **Link `static`** (one binary, no DLL search order; `shared` only beside `ort`). **The first-token penalty by our patch** (below).
- **One recognizer per model, shared between threads** (`asr::Shared`): dictation and a meeting's live
  words decode their own streams with it at the same time (every decode path in the pinned NeMo transducer is
  `const`, its state per stream; ONNX Runtime's CPU sessions take concurrent `Run`). A meeting's halves batch with
  `decode_multiple_streams`. Two threads decoding at once share the session's thread pool, so each runs about a
  third slower while both do. The penalty is a per-stream option, so one copy serves both. The after-call
  transcript takes the copy only while another part holds it (`Shared::held`), else loads its own.
- **Loaded at launch**: the dictation thread loads the model a dictation reads with before it reads a key,
  and again at once when the model, the language or a download changes it, and keeps it until Utter quits. A key
  pressed during the load waits for it.
- **Turns come from Silero**, not sherpa's endpointing; `enable_endpoint` is on
  in every recognizer for the live meeting's lines and only `is_endpoint` reads it.
- **Nemotron 3 Diarization runs on `ort`** (below); sherpa's pyannote is not used.

## Linking and ONNX Runtime

[`sherpa-onnx-sys/build.rs`](../vendor/speech/sherpa-onnx/sherpa-onnx/rust/sherpa-onnx-sys/build.rs) downloads a prebuilt
archive, ONNX Runtime inside, from `https://github.com/k2-fsa/sherpa-onnx/releases/download/v2.0.3/` at build time.

| Feature | Archive (macOS arm64 / Windows x64) | Ships |
|---|---|---|
| `static` (default) | `sherpa-onnx-v2.0.3-osx-arm64-static-lib.tar.bz2` / `…-win-x64-static-MT-Release-lib.tar.bz2` | nothing extra |
| `shared` | `…-osx-arm64-shared-lib.tar.bz2` / `…-win-x64-shared-MT-Release-lib.tar.bz2` | `libsherpa-onnx-c-api.dylib` + `libonnxruntime.dylib`; Windows `sherpa-onnx-c-api.dll`, `onnxruntime.dll`, `onnxruntime_providers_shared.dll` |

- `static` + `shared` is a build error; `default-features = false` with neither (as the [Tauri examples](../vendor/speech/sherpa-onnx/tauri-examples/non-streaming-speech-recognition-from-file/src-tauri/Cargo.toml)) means static.
- `SHERPA_ONNX_LIB_DIR` = your own `lib` folder (the fork, a GPU build); `SHERPA_ONNX_ARCHIVE_DIR` = pre-downloaded
  archives with exact names ([for-advanced-users.md](../vendor/speech/sherpa-onnx/rust-api-examples/for-advanced-users.md)).
- **What Utter does:** `make vendor` fetches the release's prebuilt archive and its source, both pinned
  by SHA-256, applies `native/sherpa-onnx-v2.0.3.patch`, rebuilds only `sherpa-onnx-core` and `sherpa-onnx-c-api`
  with CMake, and assembles `vendor/sherpa-onnx/lib-r9/` for `SHERPA_ONNX_LIB_DIR`.
- **Two traps met doing it:** rustc copies a static library into `sherpa-onnx-sys`'s rlib, so a rebuilt library in
  the same folder is ignored until that crate rebuilds (hence the revision in the folder's name); and `git apply`
  inside another repository takes paths from that repository's root and skips every file without an error
  (hence `GIT_CEILING_DIRECTORIES` and the check that the patch landed).
- **`ort` beside sherpa:** sherpa stays `static`; `ort` is built with `default-features = false` and
  `alternative-backend` (ort-sys's `disable-linking`: no download, no link of its own), and `ort::set_api` is given
  `OrtGetApiBase()->GetApi(ORT_API_VERSION)` from the ONNX Runtime 1.28.2 inside sherpa's `libonnxruntime.a`, once,
  before any session ([cargo-features.mdx](../vendor/speech/ort/docs/content/setup/cargo-features.mdx),
  [lib.rs `set_api`](../vendor/speech/ort/src/lib.rs)). One runtime in the binary, one `OrtEnv` (ONNX Runtime keeps one per
  process): since rc.14 sessions need an `ort::init().build()` `Environment`, and `build` refuses a second one per
  process even after the first is dropped ([environment.rs](../vendor/speech/ort/src/environment.rs)), so the diarizer
  builds it once after `set_api` and keeps it for the process. Version floor `api-17`, the default without
  features; 1.28.2 serves any version up to 28 ([multiversion.mdx](../vendor/speech/ort/docs/content/setup/multiversion.mdx)). That static build has the CPU
  provider only (no CoreML).
- **Threads:** half the processors, at most 4, for a post-call batch; for dictation, and the live view
  that shares its copy, the performance cores minus one, 2 to 4 (4 on an M3 Pro); measure (a live meeting runs
  two streams plus AEC; [threading.md](../vendor/speech/onnxruntime-docs/docs/performance/tune-performance/threading.md)).

| OS | Execution provider | Status |
|---|---|---|
| Both | CPU, inside the archive | The baseline |
| macOS | CoreML (`provider = "coreml"`) | In sherpa's archive, how much of the `QUInt8` graph it takes, and `ModelCacheDirectory` (else a recompile every load): all **unverified** ([CoreML EP](../vendor/speech/onnxruntime-docs/docs/execution-providers/CoreML-ExecutionProvider.md)) |
| Windows | CUDA | sherpa built `-DSHERPA_ONNX_ENABLE_GPU=ON` ([build-cuda.rst](../vendor/speech/sherpa-docs/docs/source/onnx/install/windows/build-cuda.rst)); ORT 1.28 needs CUDA 13.0 + cuDNN 9 or the 12.8 build ([CUDA EP](../vendor/speech/onnxruntime-docs/docs/execution-providers/CUDA-ExecutionProvider.md)). Only where there is an NVIDIA GPU |
| Windows | DirectML | Not in sherpa's vendored source (**unverified**); in every pyke `ort` Windows build. "Sustained engineering"; needs `ORT_SEQUENTIAL`, memory patterns off, one `Run` at a time ([DirectML EP](../vendor/speech/onnxruntime-docs/docs/execution-providers/DirectML-ExecutionProvider.md)) |

## Models

Release `asr-models`: `https://github.com/k2-fsa/sherpa-onnx/releases/download/asr-models/<package>`; SHA-256 from the
release API. The tag is rolling and assets were replaced (3.5 on 2026-07-09): pin the hash; a mismatch means
"upstream changed", never "retry".

| Package | Size | SHA-256 |
|---|---|---|
| `sherpa-onnx-nemotron-3.5-asr-streaming-0.6b-560ms-int8-2026-06-11.tar.bz2` (40 locales, Hindi among 19 transcription-ready) | 475 MB | `c6bf5e0df765f9d5b43bc9e0536d4b4b3e7d40bdf5ecf13e45f134c51c05ae3a` |
| same, `…-1120ms-int8-2026-06-11.tar.bz2` | 475 MB | `adbdd5e9fef87300c37cebfcfc4f1ebe56845c860c8a760af0a1dd65ce9beed3` |
| same, `…-320ms-…` (in the release, not the docs table) | 475 MB | `5f311142337a5c161e92d49f7a3009d8607d3836f39d610bff5307c74d1d2c53` |
| same, `…-160ms-…` / `…-80ms-…` | 475 MB | `a81909a1…f7a61a` / `fb170128…2a8d` |
| `sherpa-onnx-nemotron-speech-streaming-en-0.6b-560ms-int8-2026-04-25.tar.bz2` (English) | 464 MB | `78e2b79fcf7271553a74402a76b771b09ea40117a39566a79f52235b23db6358` |
| same, `…-1120ms-int8-2026-04-25.tar.bz2` | 464 MB | `840c48deed02d4a5975716e7b12dc0a8b1ba620776c6366f7e5677d8907edd73` |
| `silero_vad.onnx` | 644 KB | `9e2449e1087496d8d4caba907f23e0bd3f78d91fa552479bb9c23ac09cbb1fd6` |
| `silero_vad.int8.onnx` | 213 KB | `c36d490aff5ab924ca6c7aeec4d8f6bd3d22db6fa17611b9c5b17eae58ac3a20` |
| `sherpa-onnx-pyannote-segmentation-3-0.tar.bz2` (release `speaker-segmentation-models`; embeddings in `speaker-recongition-models`, sic) | 7 MB | none published: compute and pin |

Nemotron unpacks to `encoder.int8.onnx` (627 MB for 3.5), `decoder.int8.onnx`, `joiner.int8.onnx`, `tokens.txt`,
`test_wavs/` ([sherpa docs](../vendor/speech/sherpa-docs/docs/source/onnx/nemo/nemotron-streaming.rst), [export script](../vendor/speech/sherpa-onnx/scripts/nemo/nemotron-3.5-asr-streaming-0.6b/)).
On disk Nemotron 3.5 ~0.65 GB. Resident: Utter's process held 888 MB with Nemotron English
loaded, 620 MB of it in large allocations (`footprint`, 2026-10-18); per model otherwise **unmeasured**.

- **Never bundle a model.** Download on Download (dictation also on first use of the chosen model); a meeting never does.
- **Where:** `app.path().app_local_data_dir()` + `models/` ([path/desktop.rs](../vendor/tauri/tauri/crates/tauri/src/path/desktop.rs)):
  `{FOLDERID_LocalAppData}\<bundle id>` on Windows (must not roam), `~/Library/Application Support/<bundle id>` on
  macOS.
- **How:** `reqwest` 0.13.6 `stream` into a `.incomplete` sibling, `sha2` while writing, resume with `Range` +
  `If-Range` (discard on a mismatched `Content-Range`), check size and hash, unpack with `bzip2` + `tar` into a temp
  folder, rename into place. "Downloaded" means every file present and the hash matched.
- `hf-hub` (vendored `main`: async `HFClient` / `HFClientSync`, not the 0.3/0.4 `Api` of Handy's fork) only if
  Xet-backed files appear; it checks no SHA-256 ([download.rs](../vendor/speech/hf-hub/hf-hub/src/repository/download.rs)).

## Cohere Transcribe

`cohere-nano`, Cohere Transcribe 2.0 Nano
(456M, Apache 2.0), English only here, read **whole**, not streamed (`ModelSpec::reads_whole`,
`asr::Read::Whole`, [asr/whole.rs](../../crates/utter-engines/src/asr/whole.rs)).

- **Runtime:** sherpa-onnx's own Cohere recognizer (`OfflineRecognizer`, `cohere_transcribe`), which
  v2.0.3 has for the March 2B model. Our patch adds 2.0: the self-attention cache shape read from the
  decoder's input (grouped-query attention: 4 KV heads of 128), the 6-token prompt (`▁`, context,
  transcript, `pnc`, `clean` or stream option `mode=verbatim`, language), up to 12 tokens a second
  (at least 32), and a failed read marked `lang = "<|error|>"` so it is told from silence. Upstream
  tracks 2.0 in k2-fsa/sherpa-onnx#4418; drop the patch's Cohere part when it lands.
- **Packages:** built here by `tools/cohere_transcribe.py` (export to sherpa's layout, int8 MatMul
  weights) and published on Hugging Face as `hpal007/cohere-transcribe-2.0-nano-onnx-int8` (348 MB).
- **Dictation:** the audio is kept and read when the key comes up: no words while speaking, no
  clean-ahead, no hotwords (the model takes no prompt), no second read. A piece over 35 s is cut at
  its quietest 0.1 s of the last 5 s, as Cohere's processor does.
- **Meetings:** a live line per turn: Silero's follower ends it at the first chunk it hears no
  speech in (after `MIN_SILENCE_SECONDS`), or at 20 s; the line is read then. The after-call
  transcript reads each turn the same way; the script stage is skipped (English only).
- **Failures:** there is no fallback. Every read logs `whole read` (target `whole`: model, purpose,
  audio seconds, ms, words, reads and failures since start); a failed piece logs `whole read
  failed` as a warning with its reason. `grep 'whole read failed' <log>` counts them.
- **Measured** (9 Dec, M3 Pro, 4 threads, 60 synthetic clips: 12 sentences × 5 macOS voices, 665
  words): 0.3 % word error rate with number formats counted equal (9.0 % strict: "425" for "four
  hundred and twenty five") against 1.4 % for `nemotron-en-1120ms`; text 120 ms after key up on
  average against 263 ms; real-time factor 0.03; 1.1–1.4 GB of memory.
  Synthetic voices are a floor, not real speech.

## TinyASR-Utter

The speech model fine-tuned for Utter, suggested to everyone and offered in onboarding: `tinyasr-utter`, Telegram's [TinyASR](https://github.com/dkaraush/tinyasr) (about 60M parameters,
int4) with its Hindi pack fine-tuned on 20 hours of Hinglish, Hindi and English, read **whole** like Cohere
([asr/tiny.rs](../../crates/utter-engines/src/asr/tiny.rs)). The original was tried first and is not offered.

- **A helper program, not a library:** the program and its Hindi pack are GPL-3.0, and Utter is MIT or Apache-2.0. The
  program is built outside this repo and comes inside the model's package. TinyASR itself was GPL-3.0 too, and is
  Apache-2.0 since 29 Dec 2026.
  Utter starts it when the model loads, sends audio on stdin and reads a line of text back; it ends
  when its stdin closes. A read that fails, or takes 10 s longer than its
  audio, stops it; the next read starts it again, as it does one that has ended.
- **Packs:** English only reads with the English pack, anything else with the Hindi one, which writes
  English in Latin letters too. Its own language detector read mixed speech worse (34.1 % against
  27.1 %, both with 4 guesses), so it is not used.
- **Published** at [hpal007/tinyasr-utter](https://huggingface.co/hpal007/tinyasr-utter), with the
  program's complete source in `source/`, as the GPL asks. The program is in the package, so there is one package
  for macOS on Apple silicon and one for Windows x64, and the catalog names the one for the system it is built for.
- **An update:** a package before the catalog's that still works (`EARLIER` in [models.rs](../../crates/utter-engines/src/models.rs)) stays installed,
  and Settings and `utter models list` offer the newer one. The helper is stopped while the files are swapped, as
  Windows cannot replace a running program, and then runs from the new ones.
- **The end of a recording, with the English pack only,** is read when it can be heard (peak above 0.02), though the speech
  detector never opened on it. TinyASR took it for silence: 5 of 200 English dictations came back empty, and 2 do now
  (words wrong 17.9 % to 17.4 %). The first package of 30 Dec did it with the Hindi pack too, which then wrote words
  nobody said, mostly "I mean.", on 300 of 1,179 real clips without speech (fans, typing, rooms); without it 88, and the English
  pack 12. Made-up noise had not shown it: test on real sound.
- **No dots at the end:** the English pack writes "..." for the last full stop when it takes the speaker to be
  mid-sentence (50 of 200 test dictations, whose own texts never end so). A whole read's end becomes a full stop; the
  words shown while speaking keep the dots, as more may follow.
- **A failed read is not silence:** `Recognizer::finish` gives why (`Heard::failed`), and the dictation is
  kept in History with its recording, to Retry.
- **One guess for Hindi:** the helper reads the Hindi pack greedily. The library's default search keeps 4
  guesses, and "nothing was said" often scored best: whole sentences went missing, and 34 of 297 call
  turns with three or more words came back empty, against 1 read greedily (46 with 16 guesses). The
  English pack keeps 4, which reads it slightly better (17.9 % against 19.0 %).
- **Measured** (21 Dec, words wrong, script differences not counted): 24.2 % on the 40 Hinglish clips (the
  original 25.8 %, a gap chance could explain), 21.8 % on 297 call turns (26.0 %) and 23.0 % on English with the
  Hindi pack (22.5 %).
- **The original, measured** (19 Dec, counted the same way): 25.8 % on the 40 Hinglish clips
  (Nemotron 3.5 in Detect 32.3 %), 26.0 % on 297 call turns (33.1 %), 17.9 % on 200 English
  dictations with the English pack (Nemotron 3.5 told English 19.7 %) and 22.5 % with the Hindi one,
  about 40-70 ms a clip. The Hindi pack still loses words: 21 of 225 dictations came back with
  under 70 % of the words Nemotron heard (40 with 4 guesses).
- **Hotwords:** dictation gives it the same Words as Nemotron (`hotwords_line`), after the sample count
  in each request, and the helper raises each token of one by 2.0. TinyASR listens for phrases only in
  its 4-guess search, so the helper's copy of it carries a patch for the greedy one
  (`source/tinyasr-helper/patches/utter.patch` in the published source). In 88 uses of saved Words the Hindi pack wrote 48
  right (35 without) and the English pack 73 (53), with none written where it was not said in 537 test
  clips; at 3.0 some were. Words wrong overall did not rise.
- **Words while speaking, in English only**: the circle shows them ([frontend.md](frontend.md)), and they are never
  typed: the dictation is read apart from them, and they stop when the key comes up. `Recognizer::live_words` asks the helper (`begin`, `more`, `end`) on a
  thread of its own ([live_words.rs](../../src-tauri/src/live_words.rs)), at most a third of a second of audio at a time, as the whole read waits for
  the stretch being heard. Only a helper that starts with `ready live` has them; an older package shows the circle alone.
  A password field shows none. Not with the Hindi pack: it wrote Hindi nobody said for a moment in 43 of 96 English
  dictations, and the English pack in none of 50. Measured (29 Dec, M3 Pro): a word shows about when it ends (one in ten
  more than 0.3 s after), for 7 % of real time; the package of 30 Dec needs a quarter less.
- **Read while it is spoken:** the read at key up grew with the dictation, and clean-ahead had no words to work on, so
  the text came about 1.5 s after a 31 s one. [read_ahead.rs](../../src-tauri/src/read_ahead.rs) now reads at each pause of 0.3 s, once 3 s
  more was said, and only what is left at key up; `utter_core::dictation::read_ahead` says when and joins the reads.
  Each goes back at least 16 s before the end of the one before, and they join in the middle of the longest run of
  words both hold; with fewer than four in a row, it is read from the start. A failed read leaves the dictation to be read whole.
  Reads cut at a pause and put side by side changed twice as many words. Quiet audio is left unread only under half a
  second: a voice that trailed off was lost otherwise (words wrong 23.2 %, from 15.9 %).
- **Read ahead, measured** (1 Jan 2027, M3 Pro; recordings played at their own speed, key up to cleaned text): 31 s
  1,457 to 577 ms, 24 s 1,758 to 972, 19 s 1,013 to 903, 6 s 416 to 356. Words wrong, against reading whole: 87 English test
  clips of 6 s or more 15.1 % (15.2 %, with an overlap of 8 s); the same clips chained to over 30 s 16.8 % (15.9 %), Hinglish ones 24.9 %
  (24.7 %). `speed_after_key_up` in `read_ahead.rs` times it.
- **Clean-ahead** works on those reads, so a sentence is cleaned once a pause after it was read.
- **Meetings:** live lines and after-call turns as Cohere's, always with the Hindi pack, and the script
  stage runs. Live lines are read without the Words: given them, the helper wrote a lone fragment
  ("User", "Upsid") for 14 stretches of a 29 minute call where it otherwise wrote nothing, and no more of
  the Words came out right. The after-call read takes them. Measured on recorded calls, against the
  words each record keeps (a model's, not the truth): both live sides of the 29 minute call in 17 s of
  reading (a Nemotron 3.5 fine-tune 328 s); in seven calls 17 of 582 turns of five or more words came back under
  70 % as long, but in an eighth, 63 minutes, 61 of 566, 16 of its turns empty.

## Calls where the shape is the trap

Nemotron, after the [C example](../vendor/speech/sherpa-onnx/c-api-examples/streaming-nemotron-c-api.c) (no Rust example);
transducer paths, `tokens` and `num_threads` set as usual:

```rust
config.enable_endpoint = true;                     // only is_endpoint reads it; dictation never asks
let recognizer = OnlineRecognizer::create(&config) // None, no reason: set model_config.debug
    .ok_or(EngineError::Load)?;
let stream = recognizer.create_stream();           // or recognizer.reset(&stream)
stream.set_option("language", "auto");             // per stream, not in config
stream.accept_waveform(16_000, &samples);          // f32 mono, -1.0..1.0
while recognizer.is_ready(&stream) { recognizer.decode(&stream); }
stream.accept_waveform(16_000, &[0.0f32; 4_800]);  // end of a read: 0.3 s tail, then flush
stream.input_finished();
while recognizer.is_ready(&stream) { recognizer.decode(&stream); }
```

- `RecognizerResult` drops 1.13.7's `ys_probs` and `num_trailing_blanks`; read them through
  `sherpa_onnx_sys::SherpaOnnxGetOnlineStreamResultAsJson`.
- Silero: set every `VadModelConfig` / `SileroVadModelConfig` field (`sample_rate: 16_000`, `window_size: 512`,
  threshold, durations, threads, provider); `VoiceActivityDetector::create(&config, 30.0)`, `accept_waveform`,
  drain `front()`/`pop()`, `flush()` at the end.

## The first-token blank penalty

No stock option does it ([c-api.h](../vendor/speech/sherpa-onnx/sherpa-onnx/c-api/c-api.h)): `blank_penalty` applies
at every step, and NeMo greedy does read it: at 1–3 it raised the 60 test clips' word error rate from 4.5% to
7.8–10.5%.

So **our patch** (`native/sherpa-onnx-v2.0.3.patch`, in `online-transducer-greedy-search-nemo-decoder.cc`) adds three
per-stream options, all off unless set, so one recognizer serves dictation and meetings:
- `first_token_blank_penalty`: while the stream has emitted no token, the penalty comes off blank's logit before
  the argmax.
- `scripts`: `latin`, `devanagari` or both; tokens written in any other script are never emitted. ASCII,
  punctuation, digits, ₹ and special tokens always pass.
- `english_word_margin`: where the argmax begins a word with a Devanagari token, the best word-start token
  of plain English letters takes its place if it trails by no more than this. Blank against a token is
  decided first, unchanged, and tokens inside a word are never switched.

What was measured: the penalty on every read decides the script too early (Indian English into
Devanagari); on a second read of an empty one in Detect it wrote Cyrillic and Thai. Nemotron 3.5 never emits
its `<xx-YY>` language tags while decoding here, so limiting tags does nothing. Hence: the penalty only on a
second read of a dictation the first left empty, read as English at 4, and every stream limited to
its language's scripts. Taking a fixed amount off every Devanagari token instead made blank and bare spaces win
over Hindi words; the margin, set to 2 on Detect, only chooses between a Devanagari and an English word start.
Each sherpa-onnx upgrade re-applies the patch.

## Hotwords

- **The Words, and a meeting's invitees, are hotwords on every stream**: `Recognizer::hotwords` writes the terms
  (`utter_core::dictionary::hotwords`) in the model's own tokens, and `create_stream_with_hotwords` builds the
  stream's context graph ([online_asr.rs](../vendor/speech/sherpa-onnx/sherpa-onnx/rust/sherpa-onnx/src/online_asr.rs)).
- **Greedy search scores them, by our patch**: upstream scores hotwords only in `modified_beam_search`, which has
  none of our per-stream options and is set once per recognizer. Each token that continues a hotword
  ranks `HOTWORD_SCORE` (2.0) higher; `ys_probs` stay acoustic.
- **`modeling_unit = "tokens"`, our patch too**: the Nemotron packages ship no `bpe.vocab`, so the hotwords arrive
  already split. The model writes a word many ways (`▁ re le a se`, `▁t o` though `▁to` is a token), so each
  term goes in two splits (fewest tokens, and lowest ids on a log scale), neither starting on the bare `▁`,
  which begins most words and would be raised everywhere. Upstream (2.0.2) takes tokens as is only for a phrase
  that starts on a word-start piece, so a split begun after the bare `▁` still needs `"tokens"`.
- **Which terms (`hotwords::Reading`)**: none under 4 letters and digits; names in capitals in title case; and in
  a meeting no split that starts on a one-letter token, which the first-token blank penalty let win
  at a turn's start where nobody said it. Check a meeting with `tools/bench.py meeting` and `compare`.
- **A Word of 2–3 capitals is the exception (`hotwords::is_acronym`)**: the model spells "FDE" `▁F D E`, so both
  rules would drop it. On a call with 36 min of far side "FDE" as a Word took FDE from 2 to 5, mostly from
  "FD", and changed 7 of 80 turns with no lone letter added. An invitee's name never counts: it is title-cased.
- **Qwen3-ASR gets the same terms as its context text** (`qwen_words::context`), comma-separated, in the
  `X-Utter-Context` header of each `/transcribe`; the helper puts it in the prompt's system turn. On the same call it took
  FDE from 1 to 10, wrote none of the other Words where nobody said them, and changed mostly punctuation;
  reading took 192 s against 183 s.
- **Measure with** `examples/hotwords.rs` (`tokens`: how the model writes each word; `time`: greedy against beam
  after the last sample) and `examples/replay.rs` with `HOTWORDS`.

## A meeting's alphabet

- **Detect writes Indian English in Devanagari, a turn at a time.** Nemotron 3.5's language is a prompt joined to
  every encoder frame ([card](../vendor/speech/model-cards/nemotron-3.5-asr-streaming-0.6b.md)); `auto` leaves each
  token's language to the sound, and once a turn's first word is Devanagari the decoder keeps to it. The first-token
  penalty writes that first word early, and from a sound too short to tell it writes letters of other languages
  ("các", "Ō").
- **Stage 5** (`utter_core::meetings::script`): a turn with no Hindi word in it and either an English word written
  in Devanagari or a letter of neither alphabet is read again by the same model as English (`en`, Latin, penalty 4:
  `Recognizer::read_meeting_piece_in_english`), and takes that read when it has words. A turn with a Hindi word in it
  is never read again. Nemotron English skips the stage.
- **Not a fix:** the English prompt for the whole meeting (Hindi becomes English-sounding words), no first-token
  penalty (first words lost, Hindi too), a wider `english_word_margin` (Hindi lost at 8, words in two scripts), the
  read with the higher mean token log-probability (English in Devanagari scores as high as Hindi).
- **Short turns in Latin letters:** a turn of 2.5 s or less with no Devanagari and no Hindi word is read
  again as English too, and kept as Detect wrote it only when at least half its words are in the English read;
  otherwise it is dropped. A real word reads the same both ways, a stray drawn by the first-token penalty does not.
- **Measuring:** `examples/meeting_script.rs` reads a saved meeting's turns as stages 4 and 5 do and counts the
  turns in Devanagari and in other letters before and after.

## A dictation's alphabet

- **The meeting's rule, while the person speaks:** in Detect, once the whole words so far have an English word in
  Devanagari and no Hindi word (`script::english_in_devanagari`), a second stream reads the dictation from its start
  as English (`en`, Latin, no first-token penalty), taking two samples for each one that comes in until it has
  caught up. A Hindi word (`script::has_hindi`) drops it for good. At the end the whole text is judged once more,
  and the English read is taken when it has words.
- **Why not only at the end:** reading takes about a sixth of the audio's length, so a one-minute dictation would
  wait 10 s after the key comes up.
- **Measured** (2026-12-15, 260 saved dictations, words wrong against Qwen3-ASR's read, which is no true
  reference): 24.4% to 14.9% on the 249 in English; 22 changed, all closer to Qwen; none of the 11 with Hindi
  changed. The wait after the last sample went from 0.15 s to 0.3 s on those read again, 0.87 s at the longest.
- **Not caught:** English in Devanagari with a word of the Hindi list in it, or with none of the English list
  ("ब्लेड रनर"): 12 of the 249.
- **Measure with** `examples/replay.rs` and `LANGUAGE=auto`.

## Speaker separation

- **Nemotron 3 Diarization** ([card](../vendor/speech/model-cards/nemotron-3-diarization.md)): OpenMDW-1.1, up to 8
  speakers, 10 ms frames. sherpa 2.0.3 has no Sortformer. Hugging Face lists about a dozen ONNX conversions of the
  same weights (2026-10-16); Utter uses NealCaren's (`NealCaren/Nemotron-3-Diarization-ONNX`, pinned at commit
  `46642c09`, 2026-09-23): `embed.onnx` (feature stacking and projection, `features [1, N, 128]` → `embeds
  [1, ceil(N/8), 512]`), `step_int8.onnx` (encoder and head, dynamic int8 MatMuls, `embeds [1, T, 512]` →
  `logits [1, 8T, 8]`, every axis dynamic, positions from 0 each step), the Slaney filterbank and the learned silence
  embedding; made from transformers' `Nemotron3DiarizationForAudioFrameClassification` by its published
  `export_onnx.py`. Its dynamic axes let any geometry run; stage 3 runs the model card's offline one (chunk 340,
  look-ahead 40, FIFO 40, period 300, cache 264), which the export's README also describes; it reads a finished half, so the
  streaming `fast32` geometry (chunk 32, look-ahead 4, FIFO 40, period 40, cache 264) is not needed.
- **Around the graphs** (`utter_engines::diarizer`): the log-mel front end (`mel.rs`, transformers'
  `NemotronAsrStreamingFeatureExtractor`: pre-emphasis 0.97, centred 512-point STFT of a symmetric Hann 400, hop 160,
  power, `ln(x + 2^-24)`, `floor(N/160)` frames; `realfft`), and the arrival-order speaker cache (`cache.rs`,
  transformers' `Nemotron3DiarizationSpeakerCache`, the same algorithm as NeMo's `streaming_update_async`; it scores frames by the 80 ms mean of the 10 ms sigmoids).
- **Frames to turns** are `utter_core::meetings::speaker_activity`, which folds a voice with under 30 s and 2 % of the
  far side's speech into the likeliest kept voice, frame by frame, unless you named it or the call window showed it
  as a person no other voice is (`speaker_activity::unfolded`, `screen_names::voices_named`).
- **Words while the speakers are told apart**: each step's frames are final (the speaker cache keeps slots steady),
  so turns ending 2 s before the last step read are read while separation runs (`speaker_activity::early_turns`,
  `Diarizer::activity_as_read`). Only the fold needs the whole call: at the end a final turn that matches a turn read
  early keeps its words; a turn a fold changed is read again whole, since pieces read apart lose words at their edges. On a 39-minute call: the same 84 turns,
  write-up 222 s → 198 s on an M-series Pro, more on the Air, whose separation takes 103 s.
- **Against FluidAudio's CoreML runner** (`nemotron3-diarize --variant fast32-split-w8a8 --streaming
  --dump-preds`): the same slot gets each 10 ms frame on 98.8–99.5% of frames on three recorded calls, with the same
  voices. One frame fewer at the end: transformers counts `floor(N/160)`, NeMo one more.
- **Other exports seen:** `christopherthompson81/nemotron3_diarization_onnx` (fp32, 400 MB, NeMo's exact step contract
  with 80 ms and 10 ms outputs, dynamic axes); `beshkenadze/…` and `s0undy/…-int8` (the offline profile's fixed
  shapes only); `onnx-community/…` (transformers.js, the whole model); `DimQ1/…` (frontend and step, uploaded
  2026-10-13).
- Not taken: sherpa's offline pyannote (measured worse); NeMo-Speech.cpp.

## Pitfalls

- `OnlineRecognizer::create` and friends return `None` with no reason → set `debug`, check every path first.
- `VadModelConfig::default()` is all zeros (rate, window, threshold) → set every field.
- `num_threads` defaults to 1 → a slow first measurement may be one thread.
- Language has no config field; forgetting `set_option` means auto → right for meetings, wrong for a chosen dictation language. The English model ignores it.
- No 2,240 ms tier: the card lists 80–1,120 ms (`att_context_size` `[56, 0…13]`), a `[56, 27]` export is **unverified** → name the chunk size when comparing results.
- `feat_config.feature_dim` defaults to 80, metadata says 128, sherpa's handling **unverified** → decode the package's `test_wavs/` against the expected text first.
- sherpa's Silero wrapper gives segments, not per-window probabilities → our patch exposes the probability ([audio.md](audio.md#voice-activity-detection)).
- Which Silero `silero_vad.onnx` is (sherpa documents v4/v5, vendored README is v6.2.3) is **unverified** ([silero-vad.rst](../vendor/speech/sherpa-docs/docs/source/onnx/vad/silero-vad.rst)).
- sherpa's pyannote diarizer is the pipeline measured worse → never a silent substitute.
- Two static ONNX Runtimes when `ort` sits beside sherpa static (expected, **unverified**) → sherpa `shared` + `ort` `load-dynamic`.
- pyke's `ort` binaries are x86-64-v3 (AVX2) and crash before `main` on pre-Haswell CPUs ([Handy's Cargo.toml](../vendor/reference-apps/handy/src-tauri/Cargo.toml), [prebuilt-binaries.mdx](../vendor/speech/ort/docs/content/misc/prebuilt-binaries.mdx)) → on Windows `load-dynamic` against a dispatching build, never `download-binaries`.
- `ort` silently falls back to CPU when a provider fails ([execution-providers.mdx](../vendor/speech/ort/docs/content/perf/execution-providers.mdx)); sherpa's behaviour **unverified** → `.error_on_failure()` or log it; History names the provider that ran.
- The build script fetches unchecked archives and needs the network → `SHERPA_ONNX_ARCHIVE_DIR` with pinned hashes.
- sherpa's Windows archives are `/MT`; mixing with `/MD` crates is **unverified** → build the whole app on Windows early.
- Git's `link.exe` on `PATH` breaks the MSVC link on Windows.
- `hf-hub`'s default cache is `.cache/huggingface/hub` under the working directory ([client.rs](../vendor/speech/hf-hub/hf-hub/src/client.rs)) → set `cache_dir` or `local_dir`.
- `asr-models` assets change in place → only the SHA-256 is stable.
- A first-token blank penalty on audio that is not speech → a word made up from room noise ("Yeah", "Zero"), once per line → only where Silero hears speech.

## Open questions to measure

Measured on an M3 Pro (signed release build, live microphone, 560 ms int8, 2 CPU threads): real-time factor
0.37–0.39, load 0.76 s, key up to paste 317–347 ms.

1. Nemotron 3.5 real-time factor on Windows (560 and 1,120 ms; 1, 2, 4 and physical-core threads; one and two streams; battery and power). CUDA only if CPU falls short.
2. Does `feature_dim` 80 matter for Nemotron (128 in metadata)?
3. The diarizer's speed: 0.06 of real time at 4 CPU threads (FluidAudio's CoreML run of the same calls, about 0.02); is the offline geometry or a CoreML provider worth it?
4. CoreML through sherpa: does it run, take the int8 graphs, beat CPU; first-load time?
5. Resident memory per model, and of dictation plus a meeting on one recognizer, on 16 GB beside a browser, call app and cleanup helper.
6. Silero's version.
7. CPU baseline of sherpa's Windows archive (pre-AVX2 laptops).
8. Whether sherpa's `/MT` links cleanly with the other C/C++ crates.

## Read more

- sherpa-onnx: [crate README](../vendor/speech/sherpa-onnx/sherpa-onnx/rust/sherpa-onnx/README.md), [examples](../vendor/speech/sherpa-onnx/rust-api-examples/examples/),
  [Tauri examples](../vendor/speech/sherpa-onnx/tauri-examples/README.md) (they bundle models; Utter does not), [online ASR](../vendor/speech/sherpa-onnx/sherpa-onnx/c-api/docs/online-asr.dox), [VAD](../vendor/speech/sherpa-onnx/sherpa-onnx/c-api/docs/vad.dox)
- Cards: [Nemotron 3.5](../vendor/speech/model-cards/nemotron-3.5-asr-streaming-0.6b.md), [Nemotron EN](../vendor/speech/model-cards/nemotron-speech-streaming-en-0.6b.md),
  [Sortformer 4spk v2.1](../vendor/speech/model-cards/diar_streaming_sortformer_4spk-v2.1.md), [Silero](../vendor/audio/silero-vad/README.md)
- `ort`: [Cargo features](../vendor/speech/ort/docs/content/setup/cargo-features.mdx), [version mapping](../vendor/speech/ort/docs/content/misc/version-mapping.mdx)
- Neighbours: [audio.md](audio.md),
  [llm-cleanup.md](llm-cleanup.md), [packaging.md](packaging.md), [testing.md](testing.md)
