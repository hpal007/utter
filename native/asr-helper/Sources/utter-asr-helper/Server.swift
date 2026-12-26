// `serve`: a loopback HTTP/1.1 server for the app's Words stage.
//
//   GET  /health      200 "ok" (the listener opens only once the model is loaded)
//   POST /transcribe  body: 16 kHz mono little-endian PCM16 samples of one piece of a turn.
//                     X-Utter-Context (optional): the person's Words, percent-encoded UTF-8,
//                     given to the model as its context text.
//                     200 {"text": "..."}
//
// One request is read at a time: the model is not shared between threads.

import Foundation
import Network
import Qwen3ASR

final class Server {
    private let model: Qwen3ASRModel
    private let queue = DispatchQueue(label: "utter-asr-helper.requests")
    private var listener: NWListener?

    init(model: Qwen3ASRModel) { self.model = model }

    func start(host: String, port: UInt16) throws {
        let parameters = NWParameters.tcp
        parameters.requiredLocalEndpoint = .hostPort(host: NWEndpoint.Host(host), port: NWEndpoint.Port(rawValue: port)!)
        parameters.allowLocalEndpointReuse = true
        let listener = try NWListener(using: parameters)
        listener.newConnectionHandler = { [weak self] connection in
            guard let self else { return }
            connection.start(queue: self.queue)
            self.receive(connection, buffer: Data())
        }
        listener.stateUpdateHandler = { state in
            if case .failed(let error) = state { fail("listener failed: \(error)") }
        }
        listener.start(queue: queue)
        self.listener = listener
    }

    /// Reads until the headers and the whole body are in, then answers and closes.
    private func receive(_ connection: NWConnection, buffer: Data) {
        connection.receive(minimumIncompleteLength: 1, maximumLength: 1 << 20) { [weak self] data, _, done, error in
            guard let self else { return }
            var buffer = buffer
            if let data { buffer.append(data) }
            if let request = Request(buffer) {
                self.respond(connection, to: request)
            } else if done || error != nil {
                connection.cancel()
            } else {
                self.receive(connection, buffer: buffer)
            }
        }
    }

    private func respond(_ connection: NWConnection, to request: Request) {
        let (status, body): (String, Data)
        switch (request.method, request.path) {
        case ("GET", "/health"):
            (status, body) = ("200 OK", Data("ok".utf8))
        case ("POST", "/transcribe"):
            let samples: [Float] = request.body.withUnsafeBytes { raw in
                raw.bindMemory(to: Int16.self).map { Float(Int16(littleEndian: $0)) / 32768.0 }
            }
            let context = request.headers["x-utter-context"]?.removingPercentEncoding
            let text = samples.isEmpty ? "" : model.transcribe(audio: samples, sampleRate: 16000, context: context)
            let json = try! JSONSerialization.data(withJSONObject: ["text": text.trimmingCharacters(in: .whitespacesAndNewlines)])
            (status, body) = ("200 OK", json)
        default:
            (status, body) = ("404 Not Found", Data("not found".utf8))
        }
        var head = "HTTP/1.1 \(status)\r\nContent-Length: \(body.count)\r\nConnection: close\r\n"
        head += status.hasPrefix("200") && request.path == "/transcribe" ? "Content-Type: application/json\r\n\r\n" : "Content-Type: text/plain\r\n\r\n"
        connection.send(content: Data(head.utf8) + body, completion: .contentProcessed { _ in connection.cancel() })
    }
}

/// A complete HTTP request: nil until the headers and `Content-Length` bytes of body are in.
struct Request {
    let method: String
    let path: String
    let headers: [String: String]
    let body: Data

    init?(_ data: Data) {
        guard let end = data.range(of: Data("\r\n\r\n".utf8)),
              let head = String(data: data[..<end.lowerBound], encoding: .utf8) else { return nil }
        let lines = head.components(separatedBy: "\r\n")
        let first = lines[0].split(separator: " ")
        guard first.count >= 2 else { return nil }
        var headers: [String: String] = [:]
        for line in lines.dropFirst() {
            guard let colon = line.firstIndex(of: ":") else { continue }
            headers[line[..<colon].lowercased()] = line[line.index(after: colon)...].trimmingCharacters(in: .whitespaces)
        }
        let length = Int(headers["content-length"] ?? "0") ?? 0
        let body = data[end.upperBound...]
        guard body.count >= length else { return nil }
        method = String(first[0])
        path = String(first[1].split(separator: "?").first ?? "")
        self.headers = headers
        self.body = Data(body.prefix(length))
    }
}
