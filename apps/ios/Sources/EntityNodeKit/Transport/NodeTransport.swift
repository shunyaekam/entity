import Foundation

/// Transport connection lifecycle exposed to the UI.
public enum ConnectionState: Equatable, Sendable {
    case disconnected
    case connecting
    case connected(peerNode: String?)
    case reconnecting(attempt: Int, lastError: String?)

    public var isConnected: Bool {
        if case .connected = self { return true }
        return false
    }

    public var label: String {
        switch self {
        case .disconnected: return "Offline"
        case .connecting: return "Connecting…"
        case .connected(let peer): return peer.map { "Live · \($0)" } ?? "Live"
        case .reconnecting(let n, _): return "Reconnecting (\(n))…"
        }
    }
}

/// Transport kind: direct WebSocket bridge today; iroh QUIC wire (`crates/wire`) plugs into the same `NodeTransport` protocol.
public enum TransportKind: String, Codable, CaseIterable, Sendable {
    case directWebSocket = "websocket"
    case irohWire = "iroh"
}

/// Messages received from the core over any transport (WebSocket bridge now, iroh gossip/RPC later).
public enum BridgeInbound: Equatable, Sendable {
    case hello(coreNode: String, protocolVersion: Int)
    case scene(Scene)
    case patch(ScenePatch)
    case depth(Depth)
    case event(EntityEvent)
    case transcript(TranscriptLine)
    case sessionTranscript(sessionKey: String, info: Session?, lines: [TranscriptLine], error: String?)
}

/// Payload for `you.said`, carrying optional voice timing and barge-in metadata (`docs/contracts.md §1`).
public struct SaidPayload: Equatable, Sendable {
    public var text: String
    public var audioMs: Int?
    public var latencyMs: Int?
    public var bargeIn: Bool
    public var heard: String?

    public init(text: String, audioMs: Int? = nil, latencyMs: Int? = nil, bargeIn: Bool = false, heard: String? = nil) {
        self.text = text
        self.audioMs = audioMs
        self.latencyMs = latencyMs
        self.bargeIn = bargeIn
        self.heard = heard
    }
}

/// Payload for `session.continue` (`docs/contracts.md §1`, `crates/mind/src/body/sessions.rs`).
public struct SessionContinuePayload: Equatable, Sendable {
    public var session: String
    public var engine: String
    public var text: String?
    public var node: String?
    public var native: Bool

    public init(session: String, engine: String, text: String? = nil, node: String? = nil, native: Bool = false) {
        self.session = session
        self.engine = engine
        self.text = text
        self.node = node
        self.native = native
    }
}

/// Messages sent from the iOS/iPadOS node to the core.
public enum BridgeOutbound: Equatable, Sendable {
    case hello(node: String)
    case said(SaidPayload)
    case choice(id: String)
    case touch(thing: String, gesture: HandGesture?, patch: ScenePatch?, quiet: Bool)
    case continueSession(SessionContinuePayload)
    case requestSessionTranscript(session: String)
    case hush
}

/// Content-addressed bytes fetched for a store hash (`GET /blob/{hash}` now, `iroh-blobs` later).
public struct BlobPayload: Sendable {
    public let data: Data
    public let contentType: String

    public init(data: Data, contentType: String) {
        self.data = data
        self.contentType = contentType
    }
}

public enum BlobFetchError: Error, Sendable {
    case unavailable
    case invalidRequest
    case httpStatus(Int)
}

/// Protocol boundary isolating all UI, SessionStore, Scene, and Voice logic from the network layer.
/// Replace `WebSocketTransport` with `IrohTransport` (FFI/UniFFI over `crates/wire`) without touching any upper layer.
public protocol NodeTransport: AnyObject, Sendable {
    var kind: TransportKind { get }
    var messages: AsyncStream<BridgeInbound> { get }
    var states: AsyncStream<ConnectionState> { get }

    func connect(identity: NodeIdentity) async
    func disconnect() async
    func send(_ message: BridgeOutbound) async
    func fetchBlob(hash: String, thumb: Int?) async throws -> BlobPayload
}

public extension NodeTransport {
    func fetchBlob(hash: String, thumb: Int?) async throws -> BlobPayload {
        throw BlobFetchError.unavailable
    }
}

/// Wire-protocol JSON encoding/decoding shared by WebSocketTransport and tests.
public enum BridgeFraming {
    public static func encode(_ outbound: BridgeOutbound) throws -> String {
        let obj: [String: JSONValue]
        switch outbound {
        case .hello(let node):
            obj = ["hello": .object(["node": .string(node)])]
        case .said(let s):
            if s.audioMs == nil && s.latencyMs == nil && !s.bargeIn && s.heard == nil {
                obj = ["said": .string(s.text)]
            } else {
                var body: [String: JSONValue] = ["text": .string(s.text)]
                if let a = s.audioMs { body["audio_ms"] = .int(Int64(a)) }
                if let l = s.latencyMs { body["latency_ms"] = .int(Int64(l)) }
                if s.bargeIn { body["barge_in"] = .bool(true) }
                if let h = s.heard { body["heard"] = .string(h) }
                obj = ["said": .object(body)]
            }
        case .choice(let id):
            obj = ["choice": .object(["id": .string(id)])]
        case .touch(let thing, let gesture, let patch, let quiet):
            var body: [String: JSONValue] = ["thing": .string(thing)]
            if let gesture { body["gesture"] = .string(gesture.rawValue) }
            if quiet { body["quiet"] = .bool(true) }
            if let patch, !patch.isEmpty, let pv = JSONValue.from(patch) { body["patch"] = pv }
            obj = ["touch": .object(body)]
        case .continueSession(let c):
            var body: [String: JSONValue] = ["session": .string(c.session), "engine": .string(c.engine)]
            if let t = c.text?.trimmingCharacters(in: .whitespacesAndNewlines), !t.isEmpty { body["text"] = .string(t) }
            if let n = c.node, !n.isEmpty { body["node"] = .string(n) }
            if c.native { body["native"] = .bool(true) }
            obj = ["continue": .object(body)]
        case .requestSessionTranscript(let session):
            obj = ["session_transcript": .object(["session": .string(session)])]
        case .hush:
            obj = ["hush": .bool(true)]
        }
        let data = try EntityCodec.encoder.encode(JSONValue.object(obj))
        return String(decoding: data, as: UTF8.self)
    }

    public static func decode(_ raw: String) -> [BridgeInbound] {
        var out: [BridgeInbound] = []
        for line in raw.split(separator: "\n", omittingEmptySubsequences: true) {
            let trimmed = line.trimmingCharacters(in: .whitespacesAndNewlines)
            guard !trimmed.isEmpty, let data = trimmed.data(using: .utf8),
                  let root = try? EntityCodec.decoder.decode(JSONValue.self, from: data) else { continue }
            if let h = root["hello"] {
                let node = h["node"]?.stringValue ?? "core"
                let proto = h["protocol"]?.intValue ?? 1
                out.append(.hello(coreNode: node, protocolVersion: proto))
            }
            if let s = root["scene"]?.decode(Scene.self) {
                out.append(.scene(s))
            }
            if let p = root["patch"]?.decode(ScenePatch.self) {
                out.append(.patch(p))
            }
            if let d = root["depth"]?.decode(Depth.self) {
                out.append(.depth(d))
            }
            if let e = root["event"]?.decode(EntityEvent.self) {
                out.append(.event(e))
            }
            if let t = root["transcript"]?.decode(TranscriptLine.self) {
                out.append(.transcript(t))
            }
            if let st = root["session_transcript"] {
                let key = st["session"]?.stringValue ?? ""
                let info = st["info"]?.decode(Session.self)
                let lines = st["lines"]?.decode([TranscriptLine].self) ?? []
                let err = st["error"]?.stringValue
                out.append(.sessionTranscript(sessionKey: key, info: info, lines: lines, error: err))
            }
        }
        return out
    }
}

/// Clean placeholder seam for the future iroh QUIC wire transport (`crates/wire` via UniFFI / XCFramework).
/// Keeps the pairing ticket + Ed25519 NodeIdentity contract wired up so iroh drops in with zero UI changes.
public final class IrohWireTransportPlaceholder: NodeTransport, @unchecked Sendable {
    public let kind: TransportKind = .irohWire
    public let messages: AsyncStream<BridgeInbound>
    public let states: AsyncStream<ConnectionState>
    private let stateCont: AsyncStream<ConnectionState>.Continuation

    public init() {
        var sc: AsyncStream<ConnectionState>.Continuation!
        states = AsyncStream { sc = $0 }
        stateCont = sc
        messages = AsyncStream { _ in }
    }

    public func connect(identity: NodeIdentity) async {
        stateCont.yield(.reconnecting(
            attempt: 1,
            lastError: "iroh wire XCFramework not linked yet — switch to Direct Bridge (ws://<host>:7878) in Connection settings"
        ))
    }

    public func disconnect() async {
        stateCont.yield(.disconnected)
    }

    public func send(_ message: BridgeOutbound) async {}
}
