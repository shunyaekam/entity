import Foundation
import Observation

public enum WorkspaceTab: String, CaseIterable, Identifiable, Sendable {
    case scene = "Scene"
    case sessions = "Sessions"
    case debug = "Log"

    public var id: String { rawValue }
}

/// Top-level coordinator for the iOS/iPadOS entity node.
/// Connects the `NodeTransport` protocol seam to:
///  - Scene + deterministic `TouchKernel` + `HandUndoStack` + ✓ outward-action gate
///  - `SessionStore` (all sessions across nodes from `session.seen`, live transcript, steer/approve/continue)
///  - `VoiceController` (`EntityFaceCore`: Parakeet STT + Kokoro TTS + Smart Turn + barge-in)
///  - `NeedsYouNotifier` (local notifications now; APNs later)
@MainActor
@Observable
public final class NodeController {
    public var identity: NodeIdentity
    public var transportKind: TransportKind = .directWebSocket
    public private(set) var connectionState: ConnectionState = .disconnected
    public private(set) var scene: Scene = Scene()
    public private(set) var depth: Depth = Depth()
    public private(set) var recentEvents: [EntityEvent] = []
    public private(set) var lastMindError: String? = nil
    public private(set) var isThinking: Bool = false
    public private(set) var lastSpokenReply: String? = nil

    public let sessions = SessionStore()
    public let voice = VoiceController()
    public let notifier: NeedsYouNotifier
    public let undoStack = HandUndoStack()

    public var selectedTab: WorkspaceTab = .scene
    public var selectedSessionKey: String? = nil
    public var showingSettings: Bool = false
    public var showingWorkbench: Bool = false

    private let identityStore: NodeIdentityStore
    private var transport: NodeTransport
    private var messageTask: Task<Void, Never>?
    private var stateTask: Task<Void, Never>?
    private var thinkingTimeoutTask: Task<Void, Never>?
    private var blobCache: [String: BlobPayload] = [:]
    private var blobCacheOrder: [String] = []

    public init(
        transport: NodeTransport? = nil,
        identityStore: NodeIdentityStore = NodeIdentityStore(),
        notifier: NeedsYouNotifier? = nil,
        defaultNodeName: String = "ipad-node"
    ) {
        self.identityStore = identityStore
        self.identity = identityStore.loadOrCreate(defaultName: defaultNodeName)
        self.transport = transport ?? WebSocketTransport()
        self.notifier = notifier ?? NeedsYouNotifier()
        wireVoiceCallbacks()
        attachTransport(self.transport)
    }

    private func wireVoiceCallbacks() {
        voice.onYouSaid = { [weak self] payload in
            guard let self else { return }
            Task { await self.sendSaid(payload) }
        }
        voice.onHush = { [weak self] in
            guard let self else { return }
            Task { await self.transport.send(.hush) }
        }
    }

    private func attachTransport(_ t: NodeTransport) {
        messageTask?.cancel()
        stateTask?.cancel()
        self.transport = t

        stateTask = Task { [weak self] in
            for await st in t.states {
                guard let self, !Task.isCancelled else { break }
                self.connectionState = st
            }
        }
        messageTask = Task { [weak self] in
            for await msg in t.messages {
                guard let self, !Task.isCancelled else { break }
                await self.handleInbound(msg)
            }
        }
    }

    // MARK: - Connection lifecycle

    public func connect() async {
        identityStore.save(identity)
        await transport.connect(identity: identity)
    }

    public func disconnect() async {
        await transport.disconnect()
    }

    public func updateIdentityAndReconnect(
        name: String,
        bridgeURL: String,
        bridgeToken: String? = nil,
        transportKind: TransportKind,
        irohTicket: String?
    ) async {
        await disconnect()
        identity.name = NodeIdentity.sanitize(name)
        identity.bridgeURL = bridgeURL.trimmingCharacters(in: .whitespacesAndNewlines)
        let cleanToken = bridgeToken?.trimmingCharacters(in: .whitespacesAndNewlines)
        identity.bridgeToken = (cleanToken?.isEmpty == false) ? cleanToken : nil
        identity.irohTicket = irohTicket?.trimmingCharacters(in: .whitespacesAndNewlines)
        identityStore.save(identity)
        self.transportKind = transportKind

        let nextTransport: NodeTransport = switch transportKind {
        case .directWebSocket: WebSocketTransport()
        case .irohWire: IrohWireTransportPlaceholder()
        }
        attachTransport(nextTransport)
        await connect()
    }

    // MARK: - Inbound handling

    public func handleInbound(_ msg: BridgeInbound) async {
        switch msg {
        case .hello(let coreNode, _):
            connectionState = .connected(peerNode: coreNode)

        case .scene(let incoming):
            let merged = incoming.keepingHand(from: scene)
            scene = merged
            undoStack.prune(for: merged)
            await notifier.evaluate(scene: merged)

        case .patch(let patch):
            scene.apply(patch)
            await notifier.evaluate(scene: scene)

        case .depth(let d):
            depth = d

        case .event(let ev):
            recentEvents.append(ev)
            if recentEvents.count > 200 { recentEvents.removeFirst(recentEvents.count - 200) }
            if ev.kind == "mind.thinking" {
                setThinking(true)
                lastMindError = nil
            } else if ev.kind == "mind.done" {
                setThinking(false)
            } else if ev.kind == "mind.said", let text = ev.body["text"]?.stringValue {
                setThinking(false)
                lastSpokenReply = text
                voice.speak(text)
            } else if ev.kind == "face.hush" {
                voice.hush(notifyCore: false)
            } else if ev.kind == "mind.failed", let err = ev.body["error"]?.stringValue {
                setThinking(false)
                lastMindError = err
            }
            if let alert = sessions.ingest(event: ev) {
                await notifier.evaluate(alert: alert)
            }

        case .transcript(let line):
            sessions.ingest(transcriptLine: line)

        case .sessionTranscript(let key, let info, let lines, let err):
            sessions.ingest(sessionTranscriptKey: key, info: info, lines: lines, error: err)
        }
    }

    // MARK: - Outbound actions

    /// Extract a content-addressed store hash (`hash:b3:...`, `hash:q:...`, `b3:...`, `q:...`) from a thing's body.
    nonisolated public static func extractBlobHash(from body: String?) -> String? {
        guard let raw = body?.trimmingCharacters(in: .whitespacesAndNewlines), !raw.isEmpty else { return nil }
        let firstLine = raw.split(separator: "\n", maxSplits: 1).first.map(String.init) ?? raw
        let trimmed = firstLine.trimmingCharacters(in: .whitespacesAndNewlines)
        if trimmed.hasPrefix("hash:") {
            let h = String(trimmed.dropFirst(5)).trimmingCharacters(in: .whitespacesAndNewlines)
            return h.isEmpty ? nil : h
        }
        if (trimmed.hasPrefix("b3:") || trimmed.hasPrefix("q:")), !trimmed.contains(" ") {
            return trimmed
        }
        return nil
    }

    /// Fetch content-addressed bytes for a store hash (cached in memory for crisp 60fps canvas rendering).
    public func fetchBlob(hash: String, thumb: Int? = nil) async -> BlobPayload? {
        let key = "\(hash)|\(thumb ?? 0)"
        if let cached = blobCache[key] { return cached }
        guard let payload = try? await transport.fetchBlob(hash: hash, thumb: thumb) else { return nil }
        blobCache[key] = payload
        blobCacheOrder.append(key)
        if blobCacheOrder.count > 64, let oldest = blobCacheOrder.first {
            blobCacheOrder.removeFirst()
            blobCache.removeValue(forKey: oldest)
        }
        return payload
    }

    /// Send typed or spoken text (`you.said`).
    public func sendSaid(_ text: String) async {
        let trimmed = text.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty else { return }
        await sendSaid(SaidPayload(text: trimmed))
    }

    public func sendSaid(_ payload: SaidPayload) async {
        lastMindError = nil
        setThinking(true)
        await transport.send(.said(payload))
    }

    /// Explicit outward choice (`you.chose`) — only invoked from the ✓ gate / choice buttons, never from a canvas gesture.
    public func choose(id: String) async {
        lastMindError = nil
        setThinking(true)
        await transport.send(.choice(id: id))
    }

    private func setThinking(_ active: Bool) {
        thinkingTimeoutTask?.cancel()
        thinkingTimeoutTask = nil
        isThinking = active
        if active {
            thinkingTimeoutTask = Task { [weak self] in
                try? await Task.sleep(for: .seconds(90))
                guard !Task.isCancelled else { return }
                self?.isThinking = false
            }
        }
    }

    /// Apply one deterministic hand gesture in the same frame, push onto undo stack, and send `you.touched`.
    @discardableResult
    public func performGesture(_ input: GestureInput) -> HandTransformResult? {
        guard let result = TouchKernel.transform(scene: scene, input: input) else { return nil }
        scene.apply(result.patch)
        undoStack.record(gesture: input.gesture, thingId: input.id, result: result)
        let quiet = !result.wakesMind
        Task {
            await transport.send(.touch(thing: input.id, gesture: input.gesture, patch: result.patch, quiet: quiet))
        }
        return result
    }

    /// Undo the last hand gesture (exact inverse, quiet).
    @discardableResult
    public func undoLastGesture() -> Bool {
        guard let popped = undoStack.pop(for: scene) else { return false }
        scene.apply(popped.patch)
        Task {
            await transport.send(.touch(thing: popped.thingId, gesture: .undo, patch: popped.patch, quiet: true))
        }
        return true
    }

    /// Open a session and ask the core bridge to hydrate its full transcript.
    public func openSession(_ session: Session) {
        selectedSessionKey = session.key
        selectedTab = .sessions
        showingWorkbench = true
        sessions.markLoadingTranscript(session.key)
        Task {
            await transport.send(.requestSessionTranscript(session: session.key))
        }
    }

    /// Refresh an already-open session's transcript.
    public func refreshSessionTranscript(key: String) {
        sessions.markLoadingTranscript(key)
        Task {
            await transport.send(.requestSessionTranscript(session: key))
        }
    }

    /// Send `session.continue` — used both for steering/approving a waiting session on its own engine
    /// and for handing off a limited/failed session to another engine chain (e.g. `codex,agy`).
    public func continueSession(
        _ session: Session,
        engines: String,
        text: String?,
        native: Bool = false
    ) async {
        let cleanEngines = engines.trimmingCharacters(in: .whitespacesAndNewlines)
        let targetEngines = cleanEngines.isEmpty ? session.engine : cleanEngines
        sessions.markContinueRequested(sessionKey: session.key, engines: targetEngines)
        notifier.clearSession(key: session.key)
        let payload = SessionContinuePayload(
            session: session.key,
            engine: targetEngines,
            text: text,
            node: session.node,
            native: native
        )
        await transport.send(.continueSession(payload))
    }

    /// Route a tapped local notification directly to its Scene thing or Session.
    public func handleNotificationTap(kind: String, targetId: String) {
        if kind == NeedsYouNotification.Kind.sceneNeeds.rawValue {
            selectedTab = .scene
            _ = performGesture(GestureInput(gesture: .hold, id: targetId))
        } else if let s = sessions.session(forKey: targetId) {
            openSession(s)
        } else {
            selectedTab = .sessions
            selectedSessionKey = targetId
        }
    }
}
