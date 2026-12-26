// utter-asr-helper: Qwen3-ASR on MLX for the meeting Words stage.
//
//   utter-asr-helper bench <turns.jsonl> <out.jsonl> [--model-id <id>] [--context <words>]
//
// bench reads rows {"id", "audio_path"} (16 kHz mono PCM16 WAV, paths relative to the jsonl's
// parent's parent, as utter-asr-internal's test sets are), writes {"id", "text"} rows, and
// prints load time, compute time, real-time factor and per-turn times.

import Foundation
import Qwen3ASR

let defaultModel = "aufklarer/Qwen3-ASR-1.7B-MLX-8bit"

func fail(_ message: String) -> Never {
    FileHandle.standardError.write(Data("utter-asr-helper: \(message)\n".utf8))
    exit(1)
}

/// The samples of a 16 kHz mono PCM16 WAV, as floats in [-1, 1].
func readWav(_ url: URL) throws -> [Float] {
    let data = try Data(contentsOf: url)
    guard data.count > 12, String(data: data[0..<4], encoding: .ascii) == "RIFF" else {
        throw NSError(domain: "wav", code: 1, userInfo: [NSLocalizedDescriptionKey: "not a WAV: \(url.path)"])
    }
    var at = 12
    while at + 8 <= data.count {
        let id = String(data: data[at..<at + 4], encoding: .ascii) ?? ""
        let size = Int(data[at + 4..<at + 8].withUnsafeBytes { $0.loadUnaligned(as: UInt32.self) })
        if id == "data" {
            let end = min(at + 8 + size, data.count)
            return data[at + 8..<end].withUnsafeBytes { raw in
                raw.bindMemory(to: Int16.self).map { Float($0) / 32768.0 }
            }
        }
        at += 8 + size + (size & 1)
    }
    throw NSError(domain: "wav", code: 2, userInfo: [NSLocalizedDescriptionKey: "no data chunk: \(url.path)"])
}

func bench(_ input: String, _ output: String, _ modelId: String, _ context: String?) async throws {
    let inputURL = URL(fileURLWithPath: input)
    let root = inputURL.deletingLastPathComponent().deletingLastPathComponent().deletingLastPathComponent()
    let rows = try String(contentsOf: inputURL, encoding: .utf8)
        .split(separator: "\n")
        .map { try JSONSerialization.jsonObject(with: Data($0.utf8)) as! [String: Any] }

    let loadStart = Date()
    let model = try await Qwen3ASRModel.fromPretrained(modelId: modelId)
    let loadSeconds = Date().timeIntervalSince(loadStart)

    let first = try readWav(root.appendingPathComponent(rows[0]["audio_path"] as! String))
    _ = model.transcribe(audio: first, sampleRate: 16000, context: context)   // warm-up, not timed

    var lines: [String] = []
    var times: [Double] = []
    var audioSeconds = 0.0
    for (i, row) in rows.enumerated() {
        let samples = try readWav(root.appendingPathComponent(row["audio_path"] as! String))
        let start = Date()
        let text = model.transcribe(audio: samples, sampleRate: 16000, context: context)
        times.append(Date().timeIntervalSince(start))
        audioSeconds += Double(samples.count) / 16000
        let out = try JSONSerialization.data(withJSONObject: ["id": row["id"]!, "text": text.trimmingCharacters(in: .whitespacesAndNewlines)])
        lines.append(String(data: out, encoding: .utf8)!)
        if (i + 1) % 50 == 0 { print("\(i + 1)/\(rows.count)") }
    }
    try (lines.joined(separator: "\n") + "\n").write(toFile: output, atomically: true, encoding: .utf8)

    let sorted = times.sorted()
    let compute = times.reduce(0, +)
    print(String(format: "%@: %d turns, %.0f s of audio", modelId, rows.count, audioSeconds))
    print(String(format: "load %.0f s | compute %.0f s | real-time factor %.3f", loadSeconds, compute, compute / audioSeconds))
    print(String(format: "per turn: median %.2f s, worst %.2f s", sorted[sorted.count / 2], sorted.last!))
}

/// The value after `flag` in `args`, if any.
func option(_ flag: String, in args: [String]) -> String? {
    args.firstIndex(of: flag).flatMap { $0 + 1 < args.count ? args[$0 + 1] : nil }
}

/// Loads the model from `modelDir` (offline: the app downloads it) and serves until killed.
func serve(_ args: [String]) async throws -> Never {
    guard let dir = option("--model-dir", in: args), let port = option("--port", in: args).flatMap(UInt16.init) else {
        fail("usage: serve --model-dir <dir> --port <port> [--host 127.0.0.1] [--model-id <id>]")
    }
    let model = try await Qwen3ASRModel.fromPretrained(
        modelId: option("--model-id", in: args) ?? defaultModel,
        cacheDir: URL(fileURLWithPath: dir),
        offlineMode: true)
    let server = Server(model: model)
    try server.start(host: option("--host", in: args) ?? "127.0.0.1", port: port)
    while true { try await Task.sleep(nanoseconds: 3_600_000_000_000) }
}

let usage = """
    usage: utter-asr-helper bench <turns.jsonl> <out.jsonl> [--model-id <id>] [--context <words>]
           utter-asr-helper serve --model-dir <dir> --port <port> [--host 127.0.0.1] [--model-id <id>]
    """
let args = CommandLine.arguments
switch args.dropFirst().first {
case "bench":
    guard args.count >= 4 else { fail(usage) }
    let rest = Array(args.dropFirst(4))
    do {
        try await bench(args[2], args[3], option("--model-id", in: rest) ?? defaultModel, option("--context", in: rest))
    } catch { fail("\(error)") }
case "serve":
    do { try await serve(args) } catch { fail("\(error)") }
default:
    fail(usage)
}
