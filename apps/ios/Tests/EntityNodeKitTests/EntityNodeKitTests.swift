import EntityFaceCore
import EntityNodeKit
import Foundation
import XCTest

final class EntityNodeKitTests: XCTestCase {

    // MARK: - 1. Proto parity with crates/proto

    func testProtoEventAndSessionRoundTrip() throws {
        let rawEvent = """
        {"id":"01JD0000000000000000000001","time":"2026-11-29T19:50:00.123Z","node":"backdesk","source":"sessions","kind":"session.seen","body":{"session":{"id":"abc-123","engine":"claude","node":"backdesk","path":"/home/u/.claude/abc.jsonl","cwd":"/work/app","title":"Fix login","model":"claude-sonnet-4-6","started":"2026-11-29T18:00:00Z","last":"2026-11-29T19:45:00Z","turns":3,"steps":41,"usage":{"input":10,"output":900,"cache_read":120000,"cache_write":8000,"reasoning":0},"open":false,"limit":"five_hour","limited_until":"2026-11-30T00:00:00Z","origin":"human","status":"limited"}}}
        """
        let ev = try EntityCodec.decoder.decode(EntityEvent.self, from: Data(rawEvent.utf8))
        XCTAssertEqual(ev.kind, "session.seen")
        XCTAssertEqual(ev.node, "backdesk")

        let session = try XCTUnwrap(ev.body["session"]?.decode(Session.self))
        XCTAssertEqual(session.key, "claude:abc-123")
        XCTAssertEqual(session.status, .limited)
        XCTAssertEqual(session.usage.total, 128_910)
        XCTAssertEqual(session.shortCwd, "work/app")

        let reencoded = try EntityCodec.encoder.encode(ev)
        let decodedAgain = try EntityCodec.decoder.decode(EntityEvent.self, from: reencoded)
        XCTAssertEqual(decodedAgain.id, ev.id)
        XCTAssertEqual(decodedAgain.kind, ev.kind)
    }

    func testSceneApplyPatchAndKeepHandParityWithRust() throws {
        let s0JSON = #"{"things":[{"id":"a","label":"A","kind":"note"},{"id":"b","label":"B","kind":"photo"}]}"#
        let s0 = try EntityCodec.decoder.decode(Scene.self, from: Data(s0JSON.utf8))
        XCTAssertEqual(s0.things[0].state, .idle)

        let p = try EntityCodec.decoder.decode(
            ScenePatch.self,
            from: Data(#"{"focus":"a","things":[{"id":"a","open":true,"at":[0.2,0.7]},{"id":"b","on":"a","z":-3}]}"#.utf8)
        )
        let inv = try EntityCodec.decoder.decode(
            ScenePatch.self,
            from: Data(#"{"focus":"","things":[{"id":"a","open":false,"at":[]},{"id":"b","on":"","z":0}]}"#.utf8)
        )

        var s = s0
        s.apply(p)
        XCTAssertEqual(s.focus, "a")
        XCTAssertEqual(s.things[0].at, [0.2, 0.7])
        XCTAssertEqual(s.things[1].on, "a")
        XCTAssertEqual(s.things[1].z, -3)

        s.apply(inv)
        XCTAssertEqual(s, s0, "Applying inverse must restore Scene identically")

        // handOnly strips non-hand mutations and unknown things
        let malicious = try EntityCodec.decoder.decode(
            ScenePatch.self,
            from: Data(#"{"caption":"hijack","focus":"ghost","things":[{"id":"a","state":"done","label":"Z","open":true},{"id":"ghost","label":"G","kind":"note","open":true},{"id":"b","body":"x"}]}"#.utf8)
        )
        XCTAssertFalse(malicious.isHandPatch(in: s0))
        let safe = malicious.handOnly(in: s0)
        XCTAssertTrue(safe.isHandPatch(in: s0))
        XCTAssertNil(safe.caption)
        XCTAssertNil(safe.focus)
        XCTAssertEqual(safe.things?.count, 1)
        XCTAssertEqual(safe.things?.first?.id, "a")
        XCTAssertEqual(safe.things?.first?.open, true)
        XCTAssertNil(safe.things?.first?.state)

        // Mind wins field by field
        var local = s0
        local.apply(p)
        var next = try EntityCodec.decoder.decode(
            Scene.self,
            from: Data(#"{"caption":"Done.","things":[{"id":"a","label":"A","kind":"note","open":false},{"id":"c","label":"C","kind":"note"}]}"#.utf8)
        )
        next.keepHand(from: local)
        XCTAssertNil(next.things[0].open, "Mind explicitly closed it")
        XCTAssertEqual(next.things[0].at, [0.2, 0.7], "Owner hand position persists")
        XCTAssertEqual(next.focus, "a")
    }

    // MARK: - 2. Deterministic TouchKernel & exact undo

    func testTouchKernelAllGesturesAreReversibleAndSafe() throws {
        let baseScene = Scene(
            caption: "Working.",
            things: [
                SceneThing(id: "ravi", label: "Ravi", state: .needs, kind: "person", body: "Hello"),
                SceneThing(id: "server", label: "Server", state: .working, kind: "node", icon: "server"),
                SceneThing(id: "note", label: "Notes", state: .idle, kind: "note"),
            ],
            choices: [Choice(id: "send", label: "Send Reply", icon: "yes")]
        )

        let gestures: [GestureInput] = [
            GestureInput(gesture: .tap, id: "ravi"),
            GestureInput(gesture: .hold, id: "ravi"),
            GestureInput(gesture: .drag, id: "server", x: 0.3, y: 0.65),
            GestureInput(gesture: .throw, id: "server", x: 0.8, y: 0.4),
            GestureInput(gesture: .flickAway, id: "note", x: 0.98, y: 0.5),
            GestureInput(gesture: .stack, id: "note", on: "server"),
            GestureInput(gesture: .spread, id: "ravi"),
            GestureInput(gesture: .pinch, id: "ravi"),
        ]

        for g in gestures {
            let res = try XCTUnwrap(TouchKernel.transform(scene: baseScene, input: g), "Gesture \(g.gesture) failed")
            XCTAssertTrue(res.patch.isHandPatch(in: baseScene))
            let after = baseScene.applying(res.patch)
            let restored = after.applying(res.inverse)
            XCTAssertEqual(restored, baseScene, "Gesture \(g.gesture) did not invert cleanly")
            // Outward choices and thing states/labels are never touched
            XCTAssertEqual(after.choices, baseScene.choices)
            XCTAssertEqual(after.things.map(\.state), baseScene.things.map(\.state))
        }

        // Stack cycle prevention
        let stacked = baseScene.applying(TouchKernel.transform(scene: baseScene, input: GestureInput(gesture: .stack, id: "note", on: "server"))!.patch)
        XCTAssertNil(TouchKernel.transform(scene: stacked, input: GestureInput(gesture: .stack, id: "server", on: "note")))

        // Pull-apart on stack base fans children out
        let fanned = try XCTUnwrap(TouchKernel.transform(scene: stacked, input: GestureInput(gesture: .pullApart, id: "server", x: 0.5, y: 0.5)))
        let afterFan = stacked.applying(fanned.patch)
        XCTAssertNil(afterFan.thing(id: "note")?.on)
        XCTAssertNotNil(afterFan.thing(id: "note")?.at)

        // Velocity classification: fast throw off-screen becomes flick-away; slow drop on target becomes stack
        let flick = TouchKernel.classifyRelease(
            id: "note", stacked: false, releasePoint: (300, 400), velocityPtPerSec: (3200, 0), canvasSize: (400, 800), overThingId: nil
        )
        XCTAssertEqual(flick.gesture, .flickAway)

        let stack = TouchKernel.classifyRelease(
            id: "note", stacked: false, releasePoint: (200, 300), velocityPtPerSec: (50, 20), canvasSize: (400, 800), overThingId: "server"
        )
        XCTAssertEqual(stack.gesture, .stack)
        XCTAssertEqual(stack.on, "server")
    }

    // MARK: - 3. SessionStore & BridgeFraming

    @MainActor
    func testSessionStoreSearchFilterAndContinueFlow() async throws {
        let transport = MockTransport()
        let notifierCenter = RecordingNotificationCenter()
        let ctrl = NodeController(
            transport: transport,
            notifier: NeedsYouNotifier(center: notifierCenter),
            defaultNodeName: "iPad Pro!"
        )
        XCTAssertEqual(ctrl.identity.name, "ipad-pro")

        let now = Date()
        let running = Session(id: "s1", engine: "claude", node: "backdesk", cwd: "/work/alpha", title: "Alpha API", last: now, open: true, status: .running)
        let limited = Session(id: "s2", engine: "claude", node: "backdesk", cwd: "/work/beta", title: "Beta Migration", last: now.addingTimeInterval(-60), limit: "five_hour", limitedUntil: now.addingTimeInterval(3600), status: .limited)

        await ctrl.handleInbound(.event(EntityEvent(node: "backdesk", source: "sessions", kind: "session.seen", body: .object(["session": JSONValue.from(running)!]))))
        await ctrl.handleInbound(.event(EntityEvent(node: "backdesk", source: "sessions", kind: "session.seen", body: .object(["session": JSONValue.from(limited)!]))))

        XCTAssertEqual(ctrl.sessions.allSessions.count, 2)
        XCTAssertEqual(ctrl.sessions.limitedCount, 1)
        XCTAssertEqual(ctrl.sessions.runningCount, 1)

        // Search filters by title or cwd
        ctrl.sessions.searchQuery = "migration"
        XCTAssertEqual(ctrl.sessions.filteredSessions.map(\.id), ["s2"])
        ctrl.sessions.searchQuery = ""

        // Filter limited
        ctrl.sessions.statusFilter = .limited
        XCTAssertEqual(ctrl.sessions.filteredSessions.map(\.id), ["s2"])
        ctrl.sessions.statusFilter = .all

        // Continue limited session on codex,agy
        await ctrl.continueSession(limited, engines: "codex,agy", text: "finish tests", native: false)
        XCTAssertTrue(transport.sent.contains(.continueSession(SessionContinuePayload(
            session: "claude:s2", engine: "codex,agy", text: "finish tests", node: "backdesk", native: false
        ))))

        // Simulate failed continue → shows up in failed filter & notifies
        await ctrl.handleInbound(.event(EntityEvent(
            node: "backdesk", source: "sessions", kind: "session.continued",
            body: .object(["from": .string("claude:s2"), "ok": .bool(false), "error": .string("codex auth expired")])
        )))
        XCTAssertEqual(ctrl.sessions.failedCount, 1)
        ctrl.sessions.statusFilter = .failed
        XCTAssertEqual(ctrl.sessions.filteredSessions.map(\.id), ["s2"])

        // Limited + failed continue both delivered local notifications
        XCTAssertTrue(notifierCenter.delivered.contains { $0.kind == .sessionLimited && $0.targetId == "claude:s2" })
        XCTAssertTrue(notifierCenter.delivered.contains { $0.kind == .sessionFailed && $0.targetId == "claude:s2" })
    }

    // MARK: - 4. NeedsYouNotifier deduplication

    @MainActor
    func testSceneNeedsNotificationFiresOncePerTransition() async {
        let rec = RecordingNotificationCenter()
        let notifier = NeedsYouNotifier(center: rec)

        let sceneNeeds = Scene(
            caption: "Approve?",
            things: [SceneThing(id: "ravi", label: "Ravi", state: .needs, kind: "person", body: "Ready?")]
        )
        await notifier.evaluate(scene: sceneNeeds)
        await notifier.evaluate(scene: sceneNeeds) // duplicate refresh should NOT spam
        XCTAssertEqual(rec.delivered.count, 1)
        XCTAssertEqual(rec.delivered.first?.targetId, "ravi")

        // Transition to done, then back to needs → notifies again
        let sceneDone = Scene(things: [SceneThing(id: "ravi", label: "Ravi", state: .done, kind: "person")])
        await notifier.evaluate(scene: sceneDone)
        await notifier.evaluate(scene: sceneNeeds)
        XCTAssertEqual(rec.delivered.count, 2)
    }

    // MARK: - 5. BridgeFraming round-trip

    func testBridgeFramingEncodesAllOutboundKinds() throws {
        let s1 = try BridgeFraming.encode(.said(SaidPayload(text: "hello")))
        XCTAssertEqual(s1, #"{"said":"hello"}"#)

        let s2 = try BridgeFraming.encode(.said(SaidPayload(text: "wait", audioMs: 420, latencyMs: 180, bargeIn: true, heard: "Building now.")))
        XCTAssertTrue(s2.contains(#""barge_in":true"#))
        XCTAssertTrue(s2.contains(#""heard":"Building now.""#))

        let c = try BridgeFraming.encode(.continueSession(SessionContinuePayload(session: "claude:1", engine: "codex,agy", text: "go", node: "backdesk", native: true)))
        XCTAssertTrue(c.contains(#""continue""#))
        XCTAssertTrue(c.contains(#""engine":"codex,agy""#))
        XCTAssertTrue(c.contains(#""native":true"#))

        let decoded = BridgeFraming.decode(#"{"hello":{"node":"backdesk","protocol":1}}"# + "\n" + #"{"scene":{"caption":"Hi","things":[]}}"#)
        XCTAssertEqual(decoded.count, 2)
        if case .hello(let node, let proto) = decoded[0] {
            XCTAssertEqual(node, "backdesk")
            XCTAssertEqual(proto, 1)
        } else {
            XCTFail("Expected hello")
        }
    }

    // MARK: - 6. EntityFaceCore voice pipeline primitives (reused from apps/face-swift)

    func testEntityFaceCoreTurnsSentencesAndBargeIn() async {
        // Sentence splitting cuts long first clause at comma for lower TTFA
        let parts = sentences("When the server finishes building on backdesk, please notify Ravi and run the verification suite. All good?")
        XCTAssertGreaterThanOrEqual(parts.count, 2)
        XCTAssertTrue(parts[0].hasSuffix(","))

        // Turns state machine: 3 speech blocks start a turn, max silence ends it
        let turns = Turns(smart: nil, checkMs: 160, endMs: 160)
        let block = [Float](repeating: 0.1, count: BLOCK)
        XCTAssertNil(turns.push(block, 0.8))
        XCTAssertNil(turns.push(block, 0.8))
        if case .start? = turns.push(block, 0.8) {} else { XCTFail("Expected turn start on 3rd speech block") }
        var ended = false
        for _ in 0..<10 {
            if case .end(let audio, _, _, _)? = turns.push(block, 0.1) {
                XCTAssertGreaterThan(audio.count, BLOCK * 5)
                ended = true
                break
            }
        }
        XCTAssertTrue(ended, "Expected silence to terminate turn")

        // Speaker barge-in stops playback and reports heard sentences accurately
        let sink = MockSink()
        let synth = MockSynth()
        let speaker = Speaker(synth, sink)
        speaker.say("First sentence. Second sentence.")
        try? await Task.sleep(nanoseconds: 80_000_000)
        // Mark first sentence (100 samples) as played, second (100 samples) still buffered
        sink.advancePlayed(by: 100)
        let res = speaker.stop()
        XCTAssertTrue(res.was)
        XCTAssertEqual(res.heard, "First sentence.")
        XCTAssertFalse(sink.busy)
    }

    // MARK: - 7. NodeIdentity & Outward Gate classification

    func testNodeIdentitySanitizationAndOutwardGateChoices() {
        XCTAssertEqual(NodeIdentity.sanitize("  Owner's iPad Pro 13.0  "), "owners-ipad-pro-13-0")
        XCTAssertEqual(NodeIdentity.sanitize("!!!"), "ios-node")

        let suiteName = "entity.node.test.\(UUID().uuidString)"
        let defaults = UserDefaults(suiteName: suiteName)!
        defer { defaults.removePersistentDomain(forName: suiteName) }

        let store = NodeIdentityStore(defaults: defaults, keychainAccount: suiteName, useKeychain: false)
        var id1 = store.loadOrCreate(defaultName: "iPad Work")
        XCTAssertEqual(id1.name, "ipad-work")
        XCTAssertEqual(id1.endpointPublicKeyHex.count, 64)
        id1.bridgeURL = "ws://192.168.1.42:7878"
        store.save(id1)

        let id2 = store.loadOrCreate(defaultName: "ignored")
        XCTAssertEqual(id2.endpointPublicKeyHex, id1.endpointPublicKeyHex, "Ed25519 key stays stable across launches")
        XCTAssertEqual(id2.bridgeURL, "ws://192.168.1.42:7878")

        // Outward action gate: committing choices require ✓ gate; cancel/talk do not
        XCTAssertTrue(Choice(id: "send", label: "Send Reply", icon: "yes").requiresOutwardGate)
        XCTAssertTrue(Choice(id: "approve_deploy", label: "Approve").requiresOutwardGate)
        XCTAssertFalse(Choice(id: "skip", label: "Not Now", icon: "no").requiresOutwardGate)
        XCTAssertFalse(Choice(id: "revise", label: "Revise", icon: "talk").requiresOutwardGate)
    }

    func testWebSocketTransportBearerTokenHeader() {
        let withTok = NodeIdentity(name: "iphone", endpointPublicKeyHex: "aa", bridgeURL: "wss://backdesk.example.ts.net", bridgeToken: "  secret123  ")
        let req1 = WebSocketTransport.makeRequest(for: withTok)
        XCTAssertEqual(req1?.value(forHTTPHeaderField: "Authorization"), "Bearer secret123")

        let noTok = NodeIdentity(name: "iphone", endpointPublicKeyHex: "aa", bridgeURL: "ws://127.0.0.1:7878", bridgeToken: "   ")
        let req2 = WebSocketTransport.makeRequest(for: noTok)
        XCTAssertNil(req2?.value(forHTTPHeaderField: "Authorization"))
        XCTAssertNil(noTok.bridgeToken)

        let badScheme = NodeIdentity(name: "iphone", endpointPublicKeyHex: "aa", bridgeURL: "https://example.com")
        XCTAssertNil(WebSocketTransport.makeRequest(for: badScheme))

        let blobReq = WebSocketTransport.makeBlobRequest(for: withTok, hash: "b3:abc123", thumb: 480)
        XCTAssertEqual(blobReq?.url?.absoluteString, "https://backdesk.example.ts.net/blob/b3:abc123?thumb=480")
        XCTAssertEqual(blobReq?.value(forHTTPHeaderField: "Authorization"), "Bearer secret123")

        XCTAssertEqual(NodeController.extractBlobHash(from: "hash:b3:deadbeef"), "b3:deadbeef")
        XCTAssertEqual(NodeController.extractBlobHash(from: "q:123456\nCaption line"), "q:123456")
        XCTAssertNil(NodeController.extractBlobHash(from: "Plain message text"))
    }

    @MainActor
    func testNodeControllerThinkingLifecycleAndLastSpokenReply() async {
        let suiteName = "entity.thinking.test.\(UUID().uuidString)"
        let defaults = UserDefaults(suiteName: suiteName)!
        defer { defaults.removePersistentDomain(forName: suiteName) }

        let controller = NodeController(
            identityStore: NodeIdentityStore(defaults: defaults, keychainAccount: suiteName, useKeychain: false),
            notifier: NeedsYouNotifier(center: RecordingNotificationCenter()),
            defaultNodeName: "iphone-test"
        )
        XCTAssertFalse(controller.isThinking)
        XCTAssertNil(controller.lastSpokenReply)

        await controller.sendSaid("what's running?")
        XCTAssertTrue(controller.isThinking)

        let saidEv = EntityEvent(
            id: "ev1",
            time: Date(),
            node: "backdesk",
            source: "mind",
            kind: "mind.said",
            body: .object(["text": .string("Two sessions active on Mac.")])
        )
        await controller.handleInbound(.event(saidEv))
        XCTAssertFalse(controller.isThinking)
        XCTAssertEqual(controller.lastSpokenReply, "Two sessions active on Mac.")

        let thinkEv = EntityEvent(
            id: "ev2",
            time: Date(),
            node: "backdesk",
            source: "mind",
            kind: "mind.thinking",
            body: .object(["for": .string("ev0")])
        )
        await controller.handleInbound(.event(thinkEv))
        XCTAssertTrue(controller.isThinking)

        let doneEv = EntityEvent(
            id: "ev3",
            time: Date(),
            node: "backdesk",
            source: "mind",
            kind: "mind.done",
            body: .object(["for": .string("ev0"), "ok": .bool(true)])
        )
        await controller.handleInbound(.event(doneEv))
        XCTAssertFalse(controller.isThinking)
    }
}

private final class RecordingNotificationCenter: NotificationDelivering, @unchecked Sendable {
    private let lock = NSLock()
    private var _delivered: [NeedsYouNotification] = []
    var delivered: [NeedsYouNotification] { lock.lock(); defer { lock.unlock() }; return _delivered }
    func requestAuthorization() async -> Bool { true }
    func deliver(_ note: NeedsYouNotification) async {
        lock.lock()
        _delivered.append(note)
        lock.unlock()
    }
}

private final class MockSynth: SpeechSynthesizer {
    func synth(_ text: String) async throws -> [Float] {
        [Float](repeating: 0.05, count: 100)
    }
}

private final class MockSink: Sink {
    private let lock = NSLock()
    private var chunks: [[Float]] = []
    private var playedN = 0

    func put(_ audio: [Float]) { lock.lock(); chunks.append(audio); lock.unlock() }
    func clear() { lock.lock(); chunks.removeAll(); lock.unlock() }
    var busy: Bool { lock.lock(); defer { lock.unlock() }; return !chunks.isEmpty }
    var played: Int { lock.lock(); defer { lock.unlock() }; return playedN }
    func advancePlayed(by n: Int) { lock.lock(); playedN += n; lock.unlock() }
}
