# Utter

I built Utter to learn how speech and language models work. I fine-tuned a small Hinglish speech
model and a text cleanup model, and this app is where I use them. It's a personal project, free and
open source, so others can learn from it too.

- **Fine-tuning** means training an existing model further on your own examples.
- **Hinglish** is Hindi and English mixed in one sentence.

Utter is a dictation and meeting notes app for macOS and Windows. The app came first, with other
people's models; I trained these two kinds of model for it afterwards.
[Website and downloads](https://hpal007.github.io/utter/)

Made by Harishchandra Pal.

## What I learned

### Speech to text: TinyASR-Utter

- **Start:** [TinyASR](https://github.com/dkaraush/tinyasr), Telegram's small speech-to-text model.
- **Training:** I trained its Hindi model further on 20 hours of speech: 8 of Hinglish, 6 of Hindi
  and 6 of English. 6.8 of those hours are the public
  [VAANI](https://huggingface.co/datasets/ARTPARK-IISc/Vaani) set; the rest is not released.
- **Result:** the share of words it gets wrong, so lower is better.

| Test | TinyASR | TinyASR-Utter |
|---|---|---|
| Recorded calls, 297 clips | 26.0% | 21.8% |
| Hinglish dictation, 40 clips | 25.8% | 24.2% |
| English dictation, 199 clips, with the Hindi model | 22.5% | 23.0% |

- **Limits:** only the gain on calls is larger than chance. The tests are small and private, and the
  reference text for the calls came from another speech app, not checked by ear. It still drops words
  and misspells rare names.
- **Training settings matter:** with settings meant for a brand-new model, its error more than doubled
  in 50 steps. A model that is already trained needs much smaller changes.
- **So does how the model is read:** keeping four guesses at a sentence, not one, made it return
  nothing for 34 of the 297 call clips. With one guess, that was 1.

The model, its files and its limits: [tinyasr-utter](https://huggingface.co/hpal007/tinyasr-utter).

### Cleaning up the text

- **Job:** turn raw speech-to-text into what the speaker meant: no "um", no false starts, with
  punctuation.
- **Start:** Qwen3-1.7B and Gemma 4 E2B, two small open language models.
- **Training:** LoRA, which trains a small set of added weights and leaves the original model as it
  is. The examples were 7,783 pairs of raw and clean text: 4,142 from my own dictations and 3,641
  written by other language models. The Qwen one took about five hours on a Mac with 18 GB of memory.
- **Result:** on 383 dictations kept out of training.

| | Qwen | Gemma |
|---|---|---|
| Exactly the text I wanted | 36% | 39% |
| Words lost | 4.7% | 4.7% |
| Dictations where it made up a word that carries meaning | 5% | 5% |

- **Limits:** the real examples and the test are one person's dictation, mostly about software. Spoken
  lists are often left as a paragraph.
- **Shrinking a model can change what it says:** stored at 5 bits per weight, it turned "should not
  wait" into "should wait". I use 6 bits.
- **More made-up examples did not fix lists:** I added 147, and it got no better at them.

The models and their prompt:
[utter-dictation-cleanup-GGUF](https://huggingface.co/hpal007/utter-dictation-cleanup-GGUF).

## What the app does

Speech recognition runs on your machine. The app is written in Rust and TypeScript with Tauri 2, a
toolkit for desktop apps.

- **Dictation.** Hold a key, speak, and the text lands in the focused field.
  An optional cleanup pass (a local model or a cloud provider you choose)
  fixes punctuation, filler words and formatting, using the text around the
  cursor as context. With a cloud provider, your dictated text is sent to it.
- **A dictionary.** Corrections you make after a dictation become dictionary
  entries, which help names and terms come out right next time. Snippets
  expand short phrases.
- **History.** Every dictation is kept with its recording, so it can be
  played, searched, corrected, transcribed again or exported.
- **Meetings.** Record a call without adding a bot to it: your microphone and
  the other side's audio are captured separately, with echo cancelling, then
  turned into a transcript with speakers told apart, and a summary.
- **A window.** Dictations, meetings and settings in one place, with a search
  (`⌘K`) over all of them. Opening the app again shows it.
- **The `utter` command.** Settings, models, History and meetings from a
  terminal; `utter` alone opens the window.

You can also choose other people's speech and cleanup models in Settings.

**Status:** early and in active development. macOS is the main platform. Windows
has a test installer, built and tried on a Windows machine by CI at every push to
`main` (below).

## Install on macOS

macOS 14.2 or later, on Apple silicon.

1. Download `Utter_<version>_aarch64.dmg` from the
   [releases](https://github.com/hpal007/utter/releases), open it and drag Utter to
   Applications.
2. Open Utter. macOS blocks it the first time, because Apple has not checked it (it is not
   notarised). To open it anyway:
   1. In the message, click **Done**, not Move to Trash.
   2. Open System Settings ▸ Privacy & Security and scroll down to Security.
   3. Beside the line about Utter, click **Open Anyway**.
   4. Click **Open Anyway** again and confirm with your password or Touch ID.
3. A small window walks you through setting it up: the microphone, Accessibility, and the speech
   model (71 MB) with an optional cleanup model (1.4 GB).
4. Hold Right Option in any text field, speak and let go. Settings ▸ Dictation changes the key.

To use the `utter` command, link it into a folder on your `PATH`:

```bash
sudo mkdir -p /usr/local/bin && sudo ln -s /Applications/Utter.app/Contents/MacOS/utter /usr/local/bin/utter
```

## Install on Windows

Windows 10 (22H2) or 11, 64-bit; meetings need Windows 11.

1. Download `Utter_<version>_x64-setup.exe` from the
   [Windows test build](https://github.com/hpal007/utter/releases/tag/windows-test).
2. Run it. It is not signed yet, so Windows SmartScreen says it protected your
   PC: click **More info**, then **Run anyway**. It installs for you alone, with
   no administrator prompt, and puts `utter` on your `PATH`.
3. Utter starts and walks you through setting it up. One step downloads its two
   models, each with its own button: Speech (TinyASR-Utter, Hindi and English
   mixed, 71 MB) and Cleanup (1.4 GB, optional). Settings ▸ AI & Models has the
   others, and the meeting and summary models. Cleanup can also run at a cloud
   provider, set up with `utter` in a terminal (Optional, below).
   Then check the key to hold (Right Alt unless you change it) and the
   microphone; each row says what is left.
4. Hold the key in any text field, speak and let go. Utter keeps running in the
   notification area (the `^` by the clock); opening Utter again from the Start
   menu shows the window.

Uninstall it from Settings ▸ Apps. Your settings, History and models stay in
`%APPDATA%\com.harishchandrapal.utterx` and
`%LOCALAPPDATA%\com.harishchandrapal.utterx`, to delete by hand.

## Build on macOS

Needs an Apple silicon Mac with [Homebrew](https://brew.sh), Node 22.12+,
Python 3.11+ and Xcode. The Command Line Tools alone are enough for
`make check` and `make dev`; `make app` needs the full Xcode, as it builds the
Qwen3-ASR helper with `xcodebuild`.

```bash
brew install rustup cmake node python
```

Put `/opt/homebrew/opt/rustup/bin` and `~/.cargo/bin` on `PATH` (in
`~/.zshrc`) and open a new terminal. Clone the whole history: Utter's version
counts its commits, so a ZIP or a shallow clone does not build.

```bash
git clone https://github.com/hpal007/utter.git
```

```bash
cd utter
```

```bash
npm ci
```

```bash
make check
```

```bash
make dev
```

The first `make check` installs the pinned compiler (from
`rust-toolchain.toml`), builds the speech library (sherpa-onnx, with the patch
in `native/`) in about five minutes and WebRTC's echo canceller in about two.
Both need the network that first time.

`make dev` runs the app with live reload. It shows the dictation overlay and a
menu bar icon, and its window when that icon's menu opens it, while setup has
something to fix, or when it is launched again; it has a Dock icon and menus
only while that window is open. While it runs,
`cargo run -q -p utter-cli -- status` is `utter` for that build.

`make app` builds a signed "Utter Dev" bundle with the first "Apple
Development: …" identity in your keychain
([packaging.md](reference/guides/packaging.md)); it carries `utter` in
`Contents/MacOS/`. Xcode makes that identity with a free Apple ID: Settings ▸
Accounts ▸ Manage Certificates ▸ + ▸ Apple Development. macOS permissions are tied to the signature, so
use this bundle, not `make dev`, for anything that needs Accessibility or the
microphone.

`make asr-helper` builds the helper that runs Qwen3-ASR, one of the models that
can write a meeting's final transcript. `make app` runs it each time. Run it
yourself only to use Qwen3-ASR under `make dev`, or after changing
`native/asr-helper/`; `make check` does not need it.

## Build on Windows

Once per machine, in PowerShell:

1. **Microsoft C++ Build Tools**, with "Desktop development with C++" ticked
   (it includes CMake, which the first check uses to build the speech library).
2. **Rust**: `winget install --id Rustlang.Rustup`, then open a new terminal.
3. **Node LTS**: `winget install --id OpenJS.NodeJS.LTS`.
4. **Python 3.11+**: `winget install --id Python.Python.3.13`.
5. **Git**: `winget install --id Git.Git`. WebView2 is part of Windows 10 and 11.

Then, in **Developer PowerShell for VS** (from the Start menu; it puts the
compiler and CMake on the path):

```powershell
git clone https://github.com/hpal007/utter.git
cd utter
npm ci
py -3 tools/check.py
npm run tauri dev
```

`utter` is `target\debug\utter.exe` after `cargo build -p utter-cli`. Windows
has no `make`; each `make` target is a thin wrapper, so run the commands it
runs (see the [Makefile](Makefile)).

## First run of your own build

Open the bundle `make app` built
(`target/release/bundle/macos/Utter Dev.app`). It walks you through setting up,
as the download does.

From a terminal instead, on macOS:

1. Put `utter` on your `PATH`:
   `ln -s "$PWD/target/release/bundle/macos/Utter Dev.app/Contents/MacOS/utter" ~/.local/bin/utter`.
   It finds its app through the link.
2. `utter start`. It opens the bundle, so the permissions are the app's, not
   the terminal's.
3. `utter doctor` asks for what is missing (Accessibility and the microphone)
   and opens the settings page of a permission that was denied. Run it again
   until every line passes.
4. Pick a speech model: `utter doctor` names the one that suits this computer
   and why; `utter models list` lists them all. `utter models pull <id>`
   downloads it, then `utter config set model <id>` uses it for dictation and
   `utter config set meeting_model <id>` for meetings.
5. Hold the dictation key and speak; the words land in the focused field.
   The key is set with `utter config set hold`, below.

Optional:

- `utter config set hold "Right Option"` picks the hold key; `utter keys`
  lists the key names and `utter keys capture` names the keys you press.
- The other model settings: `language`, `cleanup_model`, `meeting_summary`,
  set with `utter config set`. Settings ▸ AI & Models downloads and deletes models
  too, with the disk they take.
- Cleanup: `utter config set cleanup on`, then either a local model (the Utter
  dictation cleanup model, `utter models pull utter-dictation-cleanup` and
  `utter config set cleanup_model utter-dictation-cleanup`, or your own file,
  `utter config set cleanup_model <path.gguf>`) or a cloud provider
  (`utter config set cleanup_engine cloud`, `utter config set cloud_provider groq`,
  then `utter key set groq`, which reads the key from stdin and keeps it in the
  OS key store; `utter models cloud` lists the provider's models for
  `cloud_model`). The providers are `groq`, `openai`, `anthropic` (Claude,
  `claude-opus-5-5` unless `cloud_model` names another), `openrouter` and
  `custom`; `utter config set meeting_summary cloud` writes meeting summaries
  at the same provider.
- The overlay shows only while something goes on. It sits at the bottom
  middle; drag it anywhere and it stays where you drop it. Settings puts it back.
- Meetings: `meeting_model` picks their speech model; start recording from
  the overlay's offer, the menu bar, the window's Meetings tab or
  `utter meeting start`. Meetings follows the call live and shows the write-up
  afterwards; the menu bar's live transcript and `utter meeting live` open it
  there.
- Speakers: `utter meeting speakers` numbers a meeting's speakers, and
  `utter meeting name 2 Asha` names one, as a click on their name on a
  write-up in the window does. In a Microsoft Teams call on
  macOS, with Accessibility allowed, a voice you did not name is named after
  the person Teams showed talking while they spoke.
- Folders: `utter meeting file BlueFern` files the newest meeting in a
  folder (a new name makes it), and `--series` sends later meetings of its
  calendar event there by themselves; the write-up's Folder row in the window
  does the same. `utter folders` lists them; the menu beside the Meetings
  title shows a folder's meetings alone.

Every setting is in `settings.toml` (`utter config path`). `utter config get`
lists them with the values each takes, `utter config set <key>` alone says
what one takes, `utter config edit` opens the file, and a running app picks up a
saved edit. `utter` on its own opens the window; `utter --help` lists
every command. The app's log is in `~/Library/Logs/<identifier>/utter.log`;
`utter debug log -f` follows it. Every command is described in
[cli.md](reference/guides/cli.md).

## Documentation

| | |
|---|---|
| [CONTRIBUTING.md](CONTRIBUTING.md) | Repository layout, rules and checks |
| [reference/README.md](reference/README.md) | Guides for each area, and the docs of every dependency |

`make docs` fetches every library's docs and source at the pinned version
into `reference/vendor/` (gitignored, about 75 MB), for reading offline and
searching with `rg`. It needs `git` and Python.

## License

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or
[MIT license](LICENSE-MIT), at your option.

What Utter is built with, and each part's license, is listed in
[THIRD-PARTY-LICENSES.txt](THIRD-PARTY-LICENSES.txt), which both apps carry.
The models have their own licenses: TinyASR-Utter is GPL-3.0, as TinyASR is, and Utter runs it as a
separate program; the cleanup models are Apache 2.0.

Unless you explicitly state otherwise, any contribution intentionally
submitted for inclusion in this project by you, as defined in the Apache-2.0
license, shall be dual licensed as above, without any additional terms or
conditions.
