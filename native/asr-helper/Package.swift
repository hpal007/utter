// swift-tools-version: 5.10
// utter-asr-helper: runs Qwen3-ASR on MLX for a meeting's final transcript; `make asr-helper` builds it.
import PackageDescription

let package = Package(
    name: "utter-asr-helper",
    platforms: [.macOS("15.0")],
    dependencies: [
        .package(url: "https://github.com/soniqo/speech-swift", branch: "main"),
    ],
    targets: [
        .executableTarget(
            name: "utter-asr-helper",
            dependencies: [.product(name: "Qwen3ASR", package: "speech-swift")]
        ),
    ]
)
