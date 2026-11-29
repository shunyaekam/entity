import Foundation
import Observation

public enum SessionFilter: String, CaseIterable, Identifiable, Sendable {
    case all = "All"
    case attention = "Needs You"
    case running = "Running"
    case limited = "Limited"
    case failed = "Failed"
    case done = "Done"

    public var id: String { rawValue }
}

/// Live handoff state for a session when `session.continue` is dispatched from this node.
public struct HandoffState: Equatable, Sendable {
    public enum Phase: Equatable, Sendable {
        case requested(engines: String)
        case running(engine: String, agent: String, hop: Int)
        case succeeded(engine: String, newSession: String?, summary: String?)
        case failed(error: String, limited: Bool)
    }

    public var phase: Phase
    public var updatedAt: Date

    public init(phase: Phase, updatedAt: Date = Date()) {
        self.phase = phase
        self.updatedAt = updatedAt
    }

    public var isFailed: Bool {
        if case .failed = phase { return true }
        return false
    }

    public var isInFlight: Bool {
        switch phase {
        case .requested, .running: return true
        default: return false
        }
    }
}

/// Manages all agent sessions discovered via `session.seen` events, live transcript lines,
/// handoff progress (`session.handoff` / `session.continued`), filtering, and instant search.
@MainActor
@Observable
public final class SessionStore {
    public private(set) var sessionsByKey: [String: Session] = [:]
    public private(set) var transcriptsByKey: [String: [TranscriptLine]] = [:]
    public private(set) var handoffsByKey: [String: HandoffState] = [:]
    public private(set) var loadingTranscriptFor: Set<String> = []
    public private(set) var transcriptErrorByKey: [String: String] = [:]

    public var searchQuery: String = ""
    public var statusFilter: SessionFilter = .all
    public var engineFilter: String? = nil
    public var showSubagentsAndHeadless: Bool = false

    public init() {}

    /// All sessions sorted by most recent activity first.
    public var allSessions: [Session] {
        sessionsByKey.values.sorted { ($0.last ?? .distantPast) > ($1.last ?? .distantPast) }
    }

    /// Available engines seen across sessions.
    public var availableEngines: [String] {
        Array(Set(sessionsByKey.values.map(\.engine))).sorted()
    }

    /// Counts for status telemetry badges.
    public var waitingCount: Int {
        visibleBaseSessions.filter { $0.status == .waiting }.count
    }

    public var runningCount: Int {
        visibleBaseSessions.filter { $0.status == .running }.count
    }

    public var limitedCount: Int {
        visibleBaseSessions.filter { $0.status == .limited }.count
    }

    public var failedCount: Int {
        visibleBaseSessions.filter { isFailed($0.key) }.count
    }

    public var needsYouCount: Int {
        visibleBaseSessions.filter { $0.status == .waiting || $0.status == .limited || isFailed($0.key) }.count
    }

    private var visibleBaseSessions: [Session] {
        allSessions.filter { showSubagentsAndHeadless || ($0.parent == nil && !$0.isHeadless) }
    }

    public func isFailed(_ key: String) -> Bool {
        handoffsByKey[key]?.isFailed == true
    }

    /// Filtered & searched sessions ready for display.
    public var filteredSessions: [Session] {
        let q = searchQuery.trimmingCharacters(in: .whitespacesAndNewlines).lowercased()
        return visibleBaseSessions.filter { s in
            if let ef = engineFilter, s.engine != ef { return false }
            switch statusFilter {
            case .all: break
            case .attention:
                if !(s.status == .waiting || s.status == .limited || isFailed(s.key)) { return false }
            case .running:
                if s.status != .running { return false }
            case .limited:
                if s.status != .limited { return false }
            case .failed:
                if !isFailed(s.key) { return false }
            case .done:
                if s.status != .done { return false }
            }
            if q.isEmpty { return true }
            if s.displayTitle.lowercased().contains(q) { return true }
            if s.engine.lowercased().contains(q) || s.node.lowercased().contains(q) { return true }
            if s.id.lowercased().contains(q) { return true }
            if let cwd = s.cwd?.lowercased(), cwd.contains(q) { return true }
            if let first = s.first?.lowercased(), first.contains(q) { return true }
            if let model = s.model?.lowercased(), model.contains(q) { return true }
            if let lines = transcriptsByKey[s.key] {
                if lines.contains(where: { $0.content.displayText.lowercased().contains(q) }) { return true }
            }
            return false
        }
    }

    public func session(forKey key: String) -> Session? {
        sessionsByKey[key]
    }

    public func transcript(forKey key: String) -> [TranscriptLine] {
        transcriptsByKey[key] ?? []
    }

    /// Ingest an event from the core; returns a session transition if it should notify the user.
    @discardableResult
    public func ingest(event: EntityEvent) -> SessionAlert? {
        switch event.kind {
        case "session.seen":
            guard let session = event.body["session"]?.decode(Session.self) else { return nil }
            let prev = sessionsByKey[session.key]
            sessionsByKey[session.key] = session
            if prev?.status != session.status {
                if session.status == .limited {
                    return .limited(session)
                }
                if session.status == .waiting && prev?.status == .running {
                    return .waiting(session)
                }
            }
            return nil

        case "session.handoff":
            guard let from = event.body["from"]?.stringValue else { return nil }
            let engine = event.body["engine"]?.stringValue ?? "?"
            let agent = event.body["agent"]?.stringValue ?? ""
            let hop = event.body["hop"]?.intValue ?? 0
            handoffsByKey[from] = HandoffState(phase: .running(engine: engine, agent: agent, hop: hop), updatedAt: event.time)
            return nil

        case "session.continued":
            let from = event.body["from"]?.stringValue ?? event.body["session"]?.stringValue ?? ""
            guard !from.isEmpty else { return nil }
            let ok = event.body["ok"]?.boolValue == true
            if ok {
                let engine = event.body["engine"]?.stringValue ?? "engine"
                let newSession = event.body["session"]?.stringValue
                let summary = event.body["text"]?.stringValue
                handoffsByKey[from] = HandoffState(phase: .succeeded(engine: engine, newSession: newSession, summary: summary), updatedAt: event.time)
                return nil
            } else {
                let err = event.body["error"]?.stringValue ?? "Continue failed"
                let limited = event.body["limited"]?.boolValue == true
                handoffsByKey[from] = HandoffState(phase: .failed(error: err, limited: limited), updatedAt: event.time)
                return .continueFailed(sessionKey: from, title: sessionsByKey[from]?.displayTitle ?? from, error: err)
            }

        default:
            return nil
        }
    }

    /// Ingest a live `TranscriptLine` streamed from the bridge (`agents/<id>.jsonl` or session stream).
    public func ingest(transcriptLine line: TranscriptLine) {
        // Match by exact session key (`engine:id`), parent, or active handoff agent id.
        var targetKeys: [String] = []
        if sessionsByKey[line.agent] != nil {
            targetKeys.append(line.agent)
        } else if let parent = line.parent, sessionsByKey[parent] != nil {
            targetKeys.append(parent)
        }
        for (key, st) in handoffsByKey {
            if case .running(_, let agent, _) = st.phase, agent == line.agent, !targetKeys.contains(key) {
                targetKeys.append(key)
            }
        }
        // Also store under raw agent id so mind/worker transcripts remain inspectable.
        if targetKeys.isEmpty {
            targetKeys.append(line.agent)
        }
        for key in targetKeys {
            var list = transcriptsByKey[key] ?? []
            if !list.contains(where: { $0.id == line.id }) {
                list.append(line)
                list.sort { $0.time < $1.time }
                transcriptsByKey[key] = list
            }
        }
    }

    /// Ingest an on-demand `session_transcript` reply from the bridge.
    public func ingest(sessionTranscriptKey key: String, info: Session?, lines: [TranscriptLine], error: String?) {
        loadingTranscriptFor.remove(key)
        if let info {
            sessionsByKey[info.key] = info
        }
        if let error, !error.isEmpty {
            transcriptErrorByKey[key] = error
            return
        }
        transcriptErrorByKey.removeValue(forKey: key)
        if !key.isEmpty {
            var merged = transcriptsByKey[key] ?? []
            var seen = Set(merged.map(\.id))
            for l in lines where !seen.contains(l.id) {
                merged.append(l)
                seen.insert(l.id)
            }
            merged.sort { $0.time < $1.time }
            transcriptsByKey[key] = merged
        }
    }

    public func markLoadingTranscript(_ key: String) {
        loadingTranscriptFor.insert(key)
        transcriptErrorByKey.removeValue(forKey: key)
    }

    public func markContinueRequested(sessionKey: String, engines: String) {
        handoffsByKey[sessionKey] = HandoffState(phase: .requested(engines: engines))
    }
}

public enum SessionAlert: Equatable, Sendable {
    case waiting(Session)
    case limited(Session)
    case continueFailed(sessionKey: String, title: String, error: String)
}
