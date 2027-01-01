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
    case replayEvent(EntityEvent)
    case transcript(TranscriptLine)
    case sessionTranscript(sessionKey: String, info: Session?, lines: [TranscriptLine], error: String?)
    case workspace(WorkspaceSnapshot)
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
    case draftEdit(thing: String, original: String, edited: String)
    case continueSession(SessionContinuePayload)
    case requestSessionTranscript(session: String)
    case hush
}

/// One real project on one machine (`POST /workspace/snapshot` from `scripts/sync_workspaces.py`).
public struct WorkspaceProject: Codable, Identifiable, Equatable, Sendable {
    public struct Metric: Codable, Equatable, Sendable {
        public let label: String
        public let value: String
    }
    public struct RecentFile: Codable, Equatable, Sendable {
        public let name: String
        public let dir: Bool
        public let age: String
    }
    public let id: String
    public let name: String
    public let domain: String
    public let machine: String
    public let path: String
    /// needs · working · active · idle
    public let state: String
    public let updatedAt: Int64
    public let age: String
    public let statusDoc: String
    public let docFull: String
    public let gitBranch: String
    public let gitDirty: [String]
    public let gitDiff: String
    public let summary: String
    public let openLoops: [String]
    public let recentFiles: [RecentFile]
    public let metrics: [Metric]
    public let handsCount: Int

    enum CodingKeys: String, CodingKey {
        case id, name, domain, machine, path, state, age, summary, metrics
        case updatedAt = "updated_at"
        case statusDoc = "status_doc"
        case docFull = "doc_full"
        case gitBranch = "git_branch"
        case gitDirty = "git_dirty"
        case gitDiff = "git_diff"
        case openLoops = "open_loops"
        case recentFiles = "recent_files"
        case handsCount = "hands_count"
    }

    public init(from d: Decoder) throws {
        let c = try d.container(keyedBy: CodingKeys.self)
        id = try c.decode(String.self, forKey: .id)
        name = (try? c.decode(String.self, forKey: .name)) ?? id
        domain = (try? c.decode(String.self, forKey: .domain)) ?? ""
        machine = (try? c.decode(String.self, forKey: .machine)) ?? ""
        path = (try? c.decode(String.self, forKey: .path)) ?? ""
        state = (try? c.decode(String.self, forKey: .state)) ?? "idle"
        updatedAt = (try? c.decode(Int64.self, forKey: .updatedAt)) ?? 0
        age = (try? c.decode(String.self, forKey: .age)) ?? ""
        statusDoc = (try? c.decode(String.self, forKey: .statusDoc)) ?? ""
        docFull = (try? c.decode(String.self, forKey: .docFull)) ?? ""
        gitBranch = (try? c.decode(String.self, forKey: .gitBranch)) ?? ""
        gitDirty = (try? c.decode([String].self, forKey: .gitDirty)) ?? []
        gitDiff = (try? c.decode(String.self, forKey: .gitDiff)) ?? ""
        summary = (try? c.decode(String.self, forKey: .summary)) ?? ""
        openLoops = (try? c.decode([String].self, forKey: .openLoops)) ?? []
        recentFiles = (try? c.decode([RecentFile].self, forKey: .recentFiles)) ?? []
        metrics = (try? c.decode([Metric].self, forKey: .metrics)) ?? []
        handsCount = (try? c.decode(Int.self, forKey: .handsCount)) ?? 0
    }
}

/// One agent session (a "hand") working on a project: Claude / Codex / Gemini on a machine.
public struct WorkspaceHand: Codable, Identifiable, Equatable, Sendable {
    public let id: String
    public let engine: String
    public let machine: String
    public let projectId: String
    public let projectName: String
    public let title: String
    /// working · idle
    public let status: String
    public let updatedAt: Int64
    public let age: String
    public let preview: [String]

    enum CodingKeys: String, CodingKey {
        case id, engine, machine, title, status, age, preview
        case projectId = "project_id"
        case projectName = "project_name"
        case updatedAt = "updated_at"
    }

    public init(from d: Decoder) throws {
        let c = try d.container(keyedBy: CodingKeys.self)
        id = try c.decode(String.self, forKey: .id)
        engine = (try? c.decode(String.self, forKey: .engine)) ?? "agent"
        machine = (try? c.decode(String.self, forKey: .machine)) ?? ""
        projectId = (try? c.decode(String.self, forKey: .projectId)) ?? ""
        projectName = (try? c.decode(String.self, forKey: .projectName)) ?? ""
        title = (try? c.decode(String.self, forKey: .title)) ?? ""
        status = (try? c.decode(String.self, forKey: .status)) ?? "idle"
        updatedAt = (try? c.decode(Int64.self, forKey: .updatedAt)) ?? 0
        age = (try? c.decode(String.self, forKey: .age)) ?? ""
        preview = (try? c.decode([String].self, forKey: .preview)) ?? []
    }

    public var isWorking: Bool { status == "working" }
}

/// A synthesized thread in the conscious world model.
public struct WorldThread: Codable, Identifiable, Equatable, Sendable {
    public let id: String
    public let projectId: String
    public let title: String
    public let tier: String
    public let reality: String
    public let nextAction: String
    public let links: [String]

    enum CodingKeys: String, CodingKey {
        case id, title, tier, reality, links
        case projectId = "project_id"
        case nextAction = "next_action"
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        id = (try? c.decode(String.self, forKey: .id)) ?? ""
        projectId = (try? c.decode(String.self, forKey: .projectId)) ?? ""
        title = (try? c.decode(String.self, forKey: .title)) ?? ""
        tier = (try? c.decode(String.self, forKey: .tier)) ?? ""
        reality = (try? c.decode(String.self, forKey: .reality)) ?? ""
        nextAction = (try? c.decode(String.self, forKey: .nextAction)) ?? ""
        links = (try? c.decode([String].self, forKey: .links)) ?? []
    }
}

public struct WorldModel: Codable, Equatable, Sendable {
    public let briefing: String
    public let threads: [WorldThread]

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        briefing = (try? c.decode(String.self, forKey: .briefing)) ?? ""
        threads = (try? c.decode([WorldThread].self, forKey: .threads)) ?? []
    }

    enum CodingKeys: String, CodingKey { case briefing, threads }
}

/// One unread live inbox item (Gmail / Calendar).
public struct InboxItem: Codable, Identifiable, Equatable, Sendable {
    public let id: String
    public let from: String
    public let subject: String
    public let date: String
    public let source: String
    public let kind: String
    public let canReply: Bool
    public let linkedProject: String
    public let actionLabel: String

    enum CodingKeys: String, CodingKey {
        case id, from, subject, date, source, kind
        case canReply = "can_reply"
        case linkedProject = "linked_project"
        case actionLabel = "action_label"
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        id = try c.decode(String.self, forKey: .id)
        from = (try? c.decode(String.self, forKey: .from)) ?? ""
        subject = (try? c.decode(String.self, forKey: .subject)) ?? ""
        date = (try? c.decode(String.self, forKey: .date)) ?? ""
        source = (try? c.decode(String.self, forKey: .source)) ?? ""
        kind = (try? c.decode(String.self, forKey: .kind)) ?? ""
        canReply = (try? c.decode(Bool.self, forKey: .canReply)) ?? true
        linkedProject = (try? c.decode(String.self, forKey: .linkedProject)) ?? ""
        actionLabel = (try? c.decode(String.self, forKey: .actionLabel)) ?? ""
    }
}

/// Every machine's projects + hands + live inbox, merged by the core (`GET /workspace`, `{"workspace":…}` frames).
public struct WorkspaceSnapshot: Codable, Equatable, Sendable {
    public let projects: [WorkspaceProject]
    public let hands: [WorkspaceHand]
    public let inbox: [InboxItem]
    public let worldModel: WorldModel?

    public init(projects: [WorkspaceProject] = [], hands: [WorkspaceHand] = [], inbox: [InboxItem] = [], worldModel: WorldModel? = nil) {
        self.projects = projects
        self.hands = hands
        self.inbox = inbox
        self.worldModel = worldModel
    }

    public init(from d: Decoder) throws {
        let c = try d.container(keyedBy: CodingKeys.self)
        projects = (try? c.decode([WorkspaceProject].self, forKey: .projects)) ?? []
        hands = (try? c.decode([WorkspaceHand].self, forKey: .hands)) ?? []
        inbox = (try? c.decode([InboxItem].self, forKey: .inbox)) ?? []
        worldModel = try? c.decode(WorldModel.self, forKey: .worldModel)
    }

    enum CodingKeys: String, CodingKey {
        case projects, hands, inbox
        case worldModel = "world_model"
    }

    public func hands(for projectId: String) -> [WorkspaceHand] {
        hands.filter { $0.projectId == projectId }
    }

    public var needsCount: Int { projects.filter { $0.state == "needs" }.count }
    public var workingHands: Int { hands.filter(\.isWorking).count }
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
    func fetchJSON(path: String, query: [String: String], method: String) async throws -> Data
}

public extension NodeTransport {
    func fetchBlob(hash: String, thumb: Int?) async throws -> BlobPayload {
        throw BlobFetchError.unavailable
    }
    func fetchJSON(path: String, query: [String: String] = [:], method: String = "GET") async throws -> Data {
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
        case .draftEdit(let thing, let original, let edited):
            obj = ["draft_edit": .object([
                "thing": .string(thing),
                "original": .string(original),
                "edited": .string(edited),
            ])]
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
                if root["replay"]?.boolValue == true {
                    out.append(.replayEvent(e))
                } else {
                    out.append(.event(e))
                }
            }
            if let t = root["transcript"]?.decode(TranscriptLine.self) {
                out.append(.transcript(t))
            }
            if let w = root["workspace"]?.decode(WorkspaceSnapshot.self) {
                out.append(.workspace(w))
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
