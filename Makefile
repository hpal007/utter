# Build and check targets for macOS. Windows runs the same steps without make:
# `py -3 tools/check.py`, `npm run tauri dev` (README.md).

PYTHON ?= python3
# The first Apple Development identity in the keychain unless given; never ad-hoc (packaging.md).
CODESIGN_IDENTITY ?= $(shell security find-identity -v -p codesigning 2>/dev/null | sed -n 's/.*"\(Apple Development: [^"]*\)".*/\1/p' | head -1)
# The hardened runtime loads only libraries of the program's own Apple team. The certificate `make dmg`
# signs with has no team, so llama-server would not start with it on.
HARDENED ?= true

.PHONY: check vendor licenses asr-helper dev app dmg bundle docs docs-pin docs-list docs-index

## The gate before every commit: fmt, clippy, tests, core purity, webview, docs, licences
check:
	$(PYTHON) -I tools/check.py

## Build sherpa-onnx with our patch and WebRTC AEC3, and fetch the llama-server helper for this OS into vendor/ (check runs it too)
vendor:
	$(PYTHON) -I tools/fetch_native.py
	$(PYTHON) -I tools/fetch_aec.py
	$(PYTHON) -I tools/fetch_helper.py

## Rewrite THIRD-PARTY-LICENSES.txt, which both apps ship, after a dependency changes (macOS; `make asr-helper` first)
licenses:
	$(PYTHON) -I tools/licenses.py write

## Build utter-asr-helper, which runs Qwen3-ASR on MLX for a meeting's final transcript, into vendor/asr-helper/macos/ (macOS; needs the full Xcode).
## `make app` runs it; run it yourself to use Qwen3-ASR under `make dev`, or after changing native/asr-helper/
asr-helper:
	cd native/asr-helper && xcodebuild -scheme utter-asr-helper -destination 'platform=macOS,arch=arm64' \
		-configuration Release -derivedDataPath .build/xcode -skipPackagePluginValidation -skipMacroValidation \
		'OTHER_CFLAGS=$$(inherited) -ffile-prefix-map=$(CURDIR)=/build' -quiet build
	rm -rf vendor/asr-helper/macos && mkdir -p vendor/asr-helper/macos
	cp native/asr-helper/.build/xcode/Build/Products/Release/utter-asr-helper vendor/asr-helper/macos/
	cp -R native/asr-helper/.build/xcode/Build/Products/Release/*.bundle vendor/asr-helper/macos/

## Run the app from source with live reload (not for permission tests: packaging.md)
dev:
	npm run tauri dev

## A signed dev bundle (Utter Dev, with `utter` and the helpers inside). Never ad-hoc: TCC grants would not survive a rebuild (packaging.md)
app: APP_NAME = Utter Dev
app: APP_CONFIG = src-tauri/tauri.dev.conf.json
app: bundle

## The Mac download: Utter, signed, in target/release/bundle/dmg/Utter_<version>_aarch64.dmg (packaging.md, "The Mac download").
## It is signed with the self-made certificate "Utter", which names no person; people click Open Anyway once.
## File paths the compilers keep have the builder's home folder written as /build (fetch_native.py and asr-helper do the same).
dmg: APP_NAME = Utter
dmg: APP_CONFIG = src-tauri/tauri.installer.conf.json
dmg: CODESIGN_IDENTITY = Utter
dmg: HARDENED = false
dmg: export RUSTFLAGS = --remap-path-prefix=$(HOME)=/build
dmg: bundle
	@stage="$$(mktemp -d)" && mkdir -p target/release/bundle/dmg && \
		ditto "target/release/bundle/macos/Utter.app" "$$stage/Utter.app" && \
		ln -s /Applications "$$stage/Applications" && \
		hdiutil create -ov -volname Utter -srcfolder "$$stage" -format UDZO \
			"target/release/bundle/dmg/Utter_0.2.$$(git rev-list --count HEAD)_aarch64.dmg"

# What `app` and `dmg` share; APP_NAME and APP_CONFIG say which app.
bundle: asr-helper
	@if [ -z "$(CODESIGN_IDENTITY)" ] || [ "$(CODESIGN_IDENTITY)" = "-" ]; then \
		echo "CODESIGN_IDENTITY must name a real signing identity, not empty or ad-hoc"; exit 1; fi
	@security find-identity -p codesigning | grep -q "\"$(CODESIGN_IDENTITY)\"" || \
		{ echo "no codesigning identity \"$(CODESIGN_IDENTITY)\" in the keychain"; exit 1; }
	@# The llama-server and Qwen3-ASR helpers ship as resources, which Tauri does not sign, so they are signed here.
	@# The old signature goes first: signing over it leaves its bytes, and the last signer's email, in the file.
	@for f in vendor/llama-b12774/macos/* vendor/asr-helper/macos/utter-asr-helper; do \
		codesign --remove-signature "$$f" && \
		codesign --force $(if $(filter true,$(HARDENED)),--options runtime) --sign "$(CODESIGN_IDENTITY)" "$$f" >/dev/null || exit 1; \
	done
	@# `utter` rides in the bundle's Contents/MacOS as an external binary, signed with it.
	cargo build --release --locked -p utter-cli
	mkdir -p target/utter-bin
	cp target/release/utter "target/utter-bin/utter-$$(rustc --print host-tuple)"
	@# The bundle's version, as `utter_common::version` works it out: 0.2.<commits in HEAD's history>.
	APPLE_SIGNING_IDENTITY="$(CODESIGN_IDENTITY)" npm run tauri build -- --bundles app \
		--config $(APP_CONFIG) --config '{"version":"0.2.'"$$(git rev-list --count HEAD)"'","bundle":{"macOS":{"hardenedRuntime":$(HARDENED)}}}'
	codesign --verify --deep --strict "target/release/bundle/macos/$(APP_NAME).app"

## Fetch every upstream doc source at its locked commit into reference/vendor/
docs:
	$(PYTHON) -I tools/fetch_docs.py fetch $(IDS)

## Resolve each source's ref in reference/sources.toml to a commit (sources.lock.json), then refresh the index
docs-pin:
	$(PYTHON) -I tools/fetch_docs.py pin
	$(PYTHON) -I tools/fetch_docs.py index

## Rewrite the sources table in reference/README.md
docs-index:
	$(PYTHON) -I tools/fetch_docs.py index

## List sources and whether each is fetched
docs-list:
	$(PYTHON) -I tools/fetch_docs.py list
