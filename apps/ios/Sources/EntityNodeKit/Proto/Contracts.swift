import Foundation

/// Shared JSON encoder/decoder matching `crates/proto` RFC3339 timestamps (with and without fractional seconds).
public enum EntityCodec {
    public static let decoder: JSONDecoder = {
        let d = JSONDecoder()
        d.dateDecodingStrategy = .custom { decoder in
            let c = try decoder.singleValueContainer()
            let str = try c.decode(String.self)
            if let date = parseISO8601(str) { return date }
            throw DecodingError.dataCorruptedError(in: c, debugDescription: "Invalid ISO8601 date: \(str)")
        }
        return d
    }()

    public static let encoder: JSONEncoder = {
        let e = JSONEncoder()
        e.outputFormatting = [.withoutEscapingSlashes]
        e.dateEncodingStrategy = .custom { date, encoder in
            var c = encoder.singleValueContainer()
            try c.encode(formatISO8601(date))
        }
        return e
    }()

    public static func parseISO8601(_ s: String) -> Date? {
        let f1 = ISO8601DateFormatter()
        f1.formatOptions = [.withInternetDateTime, .withFractionalSeconds]
        if let d = f1.date(from: s) { return d }
        let f2 = ISO8601DateFormatter()
        f2.formatOptions = [.withInternetDateTime]
        return f2.date(from: s)
    }

    public static func formatISO8601(_ date: Date) -> String {
        let f = ISO8601DateFormatter()
        f.formatOptions = [.withInternetDateTime, .withFractionalSeconds]
        return f.string(from: date)
    }
}

/// Crockford Base32 ULID generator matching `crates/proto` / `apps/face-swift`.
public enum ULID {
    private static let alphabet = Array("0123456789ABCDEFGHJKMNPQRSTVWXYZ")

    public static func generate(at date: Date = Date()) -> String {
        let ms = UInt64(max(0, date.timeIntervalSince1970 * 1000))
        var chars = (0..<10).reversed().map { alphabet[Int((ms >> (5 * UInt64($0))) & 31)] }
        chars += (0..<16).map { _ in alphabet[Int.random(in: 0..<32)] }
        return String(chars)
    }
}

// MARK: - 1. Event (docs/contracts.md §1)

public struct EntityEvent: Codable, Equatable, Identifiable, Sendable {
    public var id: String
    public var time: Date
    public var node: String
    public var source: String
    public var kind: String
    public var body: JSONValue
    public var parent: String?

    public init(
        id: String = ULID.generate(),
        time: Date = Date(),
        node: String,
        source: String,
        kind: String,
        body: JSONValue,
        parent: String? = nil
    ) {
        self.id = id
        self.time = time
        self.node = node
        self.source = source
        self.kind = kind
        self.body = body
        self.parent = parent
    }
}

// MARK: - 3. TranscriptLine & Session (docs/contracts.md §3, §3.1)

public enum LineType: String, Codable, Equatable, Hashable, Sendable {
    case text
    case toolCall = "tool_call"
    case toolResult = "tool_result"
    case spawn
    case done
    case user
}

public struct TranscriptLine: Codable, Equatable, Identifiable, Sendable {
    public var time: Date
    public var agent: String
    public var parent: String?
    public var model: String
    public var type: LineType
    public var content: JSONValue
    public var forkAt: UInt64?

    public var id: String {
        "\(Int64(time.timeIntervalSince1970 * 1000))-\(agent)-\(type.rawValue)-\(content.compactJSON.hashValue)"
    }

    enum CodingKeys: String, CodingKey {
        case time, agent, parent, model, type, content
        case forkAt = "fork_at"
    }

    public init(
        time: Date = Date(),
        agent: String,
        parent: String? = nil,
        model: String = "",
        type: LineType,
        content: JSONValue,
        forkAt: UInt64? = nil
    ) {
        self.time = time
        self.agent = agent
        self.parent = parent
        self.model = model
        self.type = type
        self.content = content
        self.forkAt = forkAt
    }
}

public enum SessionStatus: String, Codable, Equatable, Hashable, CaseIterable, Sendable {
    case running
    case waiting
    case done
    case limited
}

public struct Usage: Codable, Equatable, Hashable, Sendable {
    public var input: UInt64
    public var output: UInt64
    public var cacheRead: UInt64
    public var cacheWrite: UInt64
    public var reasoning: UInt64

    public var total: UInt64 { input + output + cacheRead + cacheWrite + reasoning }

    enum CodingKeys: String, CodingKey {
        case input, output, reasoning
        case cacheRead = "cache_read"
        case cacheWrite = "cache_write"
    }

    public init(input: UInt64 = 0, output: UInt64 = 0, cacheRead: UInt64 = 0, cacheWrite: UInt64 = 0, reasoning: UInt64 = 0) {
        self.input = input
        self.output = output
        self.cacheRead = cacheRead
        self.cacheWrite = cacheWrite
        self.reasoning = reasoning
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        input = try c.decodeIfPresent(UInt64.self, forKey: .input) ?? 0
        output = try c.decodeIfPresent(UInt64.self, forKey: .output) ?? 0
        cacheRead = try c.decodeIfPresent(UInt64.self, forKey: .cacheRead) ?? 0
        cacheWrite = try c.decodeIfPresent(UInt64.self, forKey: .cacheWrite) ?? 0
        reasoning = try c.decodeIfPresent(UInt64.self, forKey: .reasoning) ?? 0
    }
}

public struct Session: Codable, Equatable, Identifiable, Hashable, Sendable {
    public var id: String
    public var engine: String
    public var node: String
    public var path: String
    public var cwd: String?
    public var title: String?
    public var model: String?
    public var started: Date?
    public var last: Date?
    public var turns: UInt64
    public var steps: UInt64
    public var usage: Usage
    public var open: Bool
    public var limit: String?
    public var limitedUntil: Date?
    public var origin: String?
    public var parent: String?
    public var first: String?
    public var status: SessionStatus

    /// `engine:id`, unique across engines and nodes.
    public var key: String { "\(engine):\(id)" }

    public var displayTitle: String {
        if let t = title?.trimmingCharacters(in: .whitespacesAndNewlines), !t.isEmpty { return t }
        if let f = first?.trimmingCharacters(in: .whitespacesAndNewlines), !f.isEmpty { return f }
        return "\(engine) · \(String(id.prefix(8)))"
    }

    public var shortCwd: String {
        guard let cwd, !cwd.isEmpty else { return "" }
        let parts = cwd.split(separator: "/")
        if parts.count >= 2 { return parts.suffix(2).joined(separator: "/") }
        return cwd
    }

    public var isHeadless: Bool {
        guard let origin else { return false }
        return origin == "sdk" || origin == "codex_exec" || origin == "exec"
    }

    /// Mirrors `proto::Session::status_at` in `crates/proto/src/lib.rs`.
    public func status(at now: Date) -> SessionStatus {
        let age = last.map { now.timeIntervalSince($0) } ?? (365 * 86400)
        if let until = limitedUntil, until > now { return .limited }
        if limit != nil, limitedUntil == nil, age < 5 * 3600 { return .limited }
        if open && age < 10 * 60 { return .running }
        if isHeadless && !open { return .done }
        if age < 12 * 3600 { return .waiting }
        return .done
    }

    enum CodingKeys: String, CodingKey {
        case id, engine, node, path, cwd, title, model, started, last, turns, steps, usage, open, limit, origin, parent, first, status
        case limitedUntil = "limited_until"
    }

    public init(
        id: String,
        engine: String,
        node: String,
        path: String = "",
        cwd: String? = nil,
        title: String? = nil,
        model: String? = nil,
        started: Date? = nil,
        last: Date? = nil,
        turns: UInt64 = 0,
        steps: UInt64 = 0,
        usage: Usage = Usage(),
        open: Bool = false,
        limit: String? = nil,
        limitedUntil: Date? = nil,
        origin: String? = "human",
        parent: String? = nil,
        first: String? = nil,
        status: SessionStatus = .done
    ) {
        self.id = id
        self.engine = engine
        self.node = node
        self.path = path
        self.cwd = cwd
        self.title = title
        self.model = model
        self.started = started
        self.last = last
        self.turns = turns
        self.steps = steps
        self.usage = usage
        self.open = open
        self.limit = limit
        self.limitedUntil = limitedUntil
        self.origin = origin
        self.parent = parent
        self.first = first
        self.status = status
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        id = try c.decode(String.self, forKey: .id)
        engine = try c.decode(String.self, forKey: .engine)
        node = try c.decode(String.self, forKey: .node)
        path = try c.decodeIfPresent(String.self, forKey: .path) ?? ""
        cwd = try c.decodeIfPresent(String.self, forKey: .cwd)
        title = try c.decodeIfPresent(String.self, forKey: .title)
        model = try c.decodeIfPresent(String.self, forKey: .model)
        started = try c.decodeIfPresent(Date.self, forKey: .started)
        last = try c.decodeIfPresent(Date.self, forKey: .last)
        turns = try c.decodeIfPresent(UInt64.self, forKey: .turns) ?? 0
        steps = try c.decodeIfPresent(UInt64.self, forKey: .steps) ?? 0
        usage = try c.decodeIfPresent(Usage.self, forKey: .usage) ?? Usage()
        open = try c.decodeIfPresent(Bool.self, forKey: .open) ?? false
        limit = try c.decodeIfPresent(String.self, forKey: .limit)
        limitedUntil = try c.decodeIfPresent(Date.self, forKey: .limitedUntil)
        origin = try c.decodeIfPresent(String.self, forKey: .origin)
        parent = try c.decodeIfPresent(String.self, forKey: .parent)
        first = try c.decodeIfPresent(String.self, forKey: .first)
        status = try c.decodeIfPresent(SessionStatus.self, forKey: .status) ?? .done
    }
}

// MARK: - 5. Scene, ScenePatch, Depth (docs/contracts.md §5)

public enum ThingState: String, Codable, Equatable, Hashable, Sendable {
    case idle
    case working
    case needs
    case done
}

public struct SceneThing: Codable, Equatable, Identifiable, Hashable, Sendable {
    public var id: String
    public var label: String
    public var sub: String?
    public var state: ThingState
    public var kind: String
    public var icon: String?
    public var body: String?
    public var size: [Int]?
    // Hand fields (docs/interaction.md)
    public var open: Bool?
    public var at: [Double]?
    public var z: Double?
    public var on: String?

    public init(
        id: String,
        label: String,
        sub: String? = nil,
        state: ThingState = .idle,
        kind: String,
        icon: String? = nil,
        body: String? = nil,
        size: [Int]? = nil,
        open: Bool? = nil,
        at: [Double]? = nil,
        z: Double? = nil,
        on: String? = nil
    ) {
        self.id = id
        self.label = label
        self.sub = sub
        self.state = state
        self.kind = kind
        self.icon = icon
        self.body = body
        self.size = size
        self.open = open
        self.at = at
        self.z = z
        self.on = on
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        id = try c.decode(String.self, forKey: .id)
        label = try c.decode(String.self, forKey: .label)
        sub = try c.decodeIfPresent(String.self, forKey: .sub)
        state = try c.decodeIfPresent(ThingState.self, forKey: .state) ?? .idle
        kind = try c.decode(String.self, forKey: .kind)
        icon = try c.decodeIfPresent(String.self, forKey: .icon)
        body = try c.decodeIfPresent(String.self, forKey: .body)
        size = try c.decodeIfPresent([Int].self, forKey: .size)
        open = try c.decodeIfPresent(Bool.self, forKey: .open)
        at = try c.decodeIfPresent([Double].self, forKey: .at)
        z = try c.decodeIfPresent(Double.self, forKey: .z)
        on = try c.decodeIfPresent(String.self, forKey: .on)
    }
}

public struct ThingPatch: Codable, Equatable, Sendable {
    public var id: String
    public var label: String?
    public var sub: String?
    public var state: ThingState?
    public var kind: String?
    public var icon: String?
    public var body: String?
    public var size: [Int]?
    public var open: Bool?
    public var at: [Double]?
    public var z: Double?
    public var on: String?

    public init(
        id: String,
        label: String? = nil,
        sub: String? = nil,
        state: ThingState? = nil,
        kind: String? = nil,
        icon: String? = nil,
        body: String? = nil,
        size: [Int]? = nil,
        open: Bool? = nil,
        at: [Double]? = nil,
        z: Double? = nil,
        on: String? = nil
    ) {
        self.id = id
        self.label = label
        self.sub = sub
        self.state = state
        self.kind = kind
        self.icon = icon
        self.body = body
        self.size = size
        self.open = open
        self.at = at
        self.z = z
        self.on = on
    }

    public var hasNonHandFields: Bool {
        label != nil || sub != nil || state != nil || kind != nil || icon != nil || body != nil || size != nil
    }

    public var hasHandFields: Bool {
        open != nil || at != nil || z != nil || on != nil
    }
}

public struct ScenePatch: Codable, Equatable, Sendable {
    public var caption: String?
    public var things: [ThingPatch]?
    public var focus: String?

    public init(caption: String? = nil, things: [ThingPatch]? = nil, focus: String? = nil) {
        self.caption = caption
        self.things = things
        self.focus = focus
    }

    public var isEmpty: Bool {
        caption == nil && (things?.isEmpty ?? true) && focus == nil
    }
}

public struct Choice: Codable, Equatable, Identifiable, Hashable, Sendable {
    public var id: String
    public var label: String
    public var icon: String?

    public init(id: String, label: String, icon: String? = nil) {
        self.id = id
        self.label = label
        self.icon = icon
    }

    /// True if this choice represents an outward/committing action that requires the explicit ✓ gate.
    public var requiresOutwardGate: Bool {
        if icon == "yes" { return true }
        let lower = "\(id) \(label)".lowercased()
        let outwardWords = ["accept", "approve", "send", "reply", "publish", "merge", "pay", "spend", "deploy", "build", "confirm", "yes"]
        return outwardWords.contains { lower.contains($0) }
    }
}

public struct SceneEdge: Codable, Equatable, Hashable, Sendable {
    public var from: String
    public var to: String

    public init(_ from: String, _ to: String) {
        self.from = from
        self.to = to
    }

    public init(from decoder: Decoder) throws {
        var c = try decoder.unkeyedContainer()
        from = try c.decode(String.self)
        to = try c.decode(String.self)
    }

    public func encode(to encoder: Encoder) throws {
        var c = encoder.unkeyedContainer()
        try c.encode(from)
        try c.encode(to)
    }
}

public struct Scene: Codable, Equatable, Sendable {
    public var caption: String?
    public var status: String?
    public var things: [SceneThing]
    public var edges: [SceneEdge]
    public var choices: [Choice]
    public var focus: String?

    public init(
        caption: String? = nil,
        status: String? = nil,
        things: [SceneThing] = [],
        edges: [SceneEdge] = [],
        choices: [Choice] = [],
        focus: String? = nil
    ) {
        self.caption = caption
        self.status = status
        self.things = things
        self.edges = edges
        self.choices = choices
        self.focus = focus
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        caption = try c.decodeIfPresent(String.self, forKey: .caption)
        status = try c.decodeIfPresent(String.self, forKey: .status)
        things = try c.decodeIfPresent([SceneThing].self, forKey: .things) ?? []
        edges = try c.decodeIfPresent([SceneEdge].self, forKey: .edges) ?? []
        choices = try c.decodeIfPresent([Choice].self, forKey: .choices) ?? []
        focus = try c.decodeIfPresent(String.self, forKey: .focus)
    }
}

public struct Cluster: Codable, Equatable, Identifiable, Sendable {
    public var id: String
    public var name: String
    public var count: UInt64
    public var kind: String
    public var size: UInt32?

    public init(id: String, name: String, count: UInt64 = 0, kind: String = "", size: UInt32? = nil) {
        self.id = id
        self.name = name
        self.count = count
        self.kind = kind
        self.size = size
    }
}

public struct Depth: Codable, Equatable, Sendable {
    public var today: [SceneThing]
    public var clusters: [Cluster]
    public var span: [Int]?

    public init(today: [SceneThing] = [], clusters: [Cluster] = [], span: [Int]? = nil) {
        self.today = today
        self.clusters = clusters
        self.span = span
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        today = try c.decodeIfPresent([SceneThing].self, forKey: .today) ?? []
        clusters = try c.decodeIfPresent([Cluster].self, forKey: .clusters) ?? []
        span = try c.decodeIfPresent([Int].self, forKey: .span)
    }
}
