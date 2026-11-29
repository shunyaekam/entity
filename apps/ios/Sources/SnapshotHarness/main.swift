import EntityNodeKit
import EntityNodeUI
import Foundation
import SwiftUI

#if os(macOS)
import AppKit
#endif

/// Headless UI smoke test + SwiftUI screenshot renderer.
/// Exercises the live `NodeController` + `RootWorkspaceView` across iPad Pro 11" (1194×834) and
/// iPhone 16 Pro (393×852) viewports and writes PNG screenshots to the requested output directory.
@main
struct SnapshotHarness {
    @MainActor
    static func main() {
        #if os(macOS)
        let app = NSApplication.shared
        app.setActivationPolicy(.prohibited)
        app.finishLaunching()

        Task { @MainActor in
            do {
                try await run()
                exit(0)
            } catch {
                fputs("SnapshotHarness error: \(error)\n", stderr)
                exit(1)
            }
        }
        RunLoop.main.run()
        #endif
    }

    @MainActor
    static func run() async throws {
        #if os(macOS)

        let outDir: URL
        if let arg = CommandLine.arguments.dropFirst().first {
            outDir = URL(fileURLWithPath: arg)
        } else {
            outDir = FileManager.default.homeDirectoryForCurrentUser.appendingPathComponent(".entity/agy/ios-screens")
        }
        try FileManager.default.createDirectory(at: outDir, withIntermediateDirectories: true)

        let transport = MockTransport()
        let ctrl = NodeController(transport: transport, defaultNodeName: "ipad-pro")
        await ctrl.connect()

        let now = Date()
        let sLimited = Session(
            id: "25e5faa2-91ab-4d30-a111-000000000001",
            engine: "claude",
            node: "backdesk",
            cwd: "/home/entity/work/api-server",
            title: "Refactor auth token refresh & tests",
            model: "claude-sonnet-4-6",
            started: now.addingTimeInterval(-3600),
            last: now.addingTimeInterval(-120),
            turns: 6,
            steps: 42,
            usage: Usage(input: 4200, output: 3100, cacheRead: 118_000, cacheWrite: 6400),
            open: false,
            limit: "five_hour",
            limitedUntil: now.addingTimeInterval(4200),
            status: .limited
        )
        let sWaiting = Session(
            id: "8b10cc44-1122-4499-9876-000000000002",
            engine: "codex",
            node: "backdesk",
            cwd: "/home/entity/work/entity",
            title: "Wire transport iOS UniFFI bindings",
            model: "gpt-5-codex",
            started: now.addingTimeInterval(-1800),
            last: now.addingTimeInterval(-45),
            turns: 4,
            steps: 19,
            usage: Usage(input: 1800, output: 1950, cacheRead: 42_000),
            open: false,
            status: .waiting
        )
        let sRunning = Session(
            id: "99a1ff00-3344-4555-8888-000000000003",
            engine: "agy",
            node: "book",
            cwd: "/Users/owner/entity",
            title: "Build iOS node SwiftUI shell",
            model: "gemini-4-neon",
            started: now.addingTimeInterval(-900),
            last: now.addingTimeInterval(-8),
            turns: 3,
            steps: 27,
            usage: Usage(input: 2100, output: 2800, cacheRead: 64_000),
            open: true,
            status: .running
        )
        let sDone = Session(
            id: "77c0de00-1111-4444-aaaa-000000000004",
            engine: "claude",
            node: "backdesk",
            cwd: "/home/entity/work/connectors",
            title: "Import Google Takeout mbox stream",
            model: "claude-haiku-4-5",
            started: now.addingTimeInterval(-90000),
            last: now.addingTimeInterval(-80000),
            turns: 2,
            steps: 14,
            usage: Usage(input: 900, output: 850, cacheRead: 12_000),
            open: false,
            status: .done
        )

        for s in [sLimited, sWaiting, sRunning, sDone] {
            if let sv = JSONValue.from(s) {
                await ctrl.handleInbound(.event(EntityEvent(node: s.node, source: "sessions", kind: "session.seen", body: .object(["session": sv]))))
            }
        }

        // Seed live transcript for the waiting session
        let lines: [TranscriptLine] = [
            TranscriptLine(time: now.addingTimeInterval(-320), agent: sWaiting.key, model: "gpt-5-codex", type: .user, content: .string("Expose crates/wire pairing and log sync behind a UniFFI boundary for iOS.")),
            TranscriptLine(time: now.addingTimeInterval(-260), agent: sWaiting.key, model: "gpt-5-codex", type: .toolCall, content: .object(["name": .string("Read"), "input": .object(["path": .string("crates/wire/src/lib.rs")])])),
            TranscriptLine(time: now.addingTimeInterval(-220), agent: sWaiting.key, model: "gpt-5-codex", type: .text, content: .string("Mapped Node::pair, Node::accept, and gossip log stream. Ready to add the UDL interface and build the XCFramework target.")),
            TranscriptLine(time: now.addingTimeInterval(-45), agent: sWaiting.key, model: "gpt-5-codex", type: .text, content: .string("Waiting on confirmation: should the iOS node write its own events/<node>.jsonl locally or relay through backdesk first?")),
        ]
        await ctrl.handleInbound(.sessionTranscript(sessionKey: sWaiting.key, info: sWaiting, lines: lines, error: nil))

        // Seed active Scene with true-form things, edges, hand-opened item, and ✓ outward choices
        await ctrl.handleInbound(.scene(EntityNodeKit.Scene(
            caption: "Backdesk webhook verified. Approve outward reply to Ravi?",
            status: "1 agent working · 1 thing needs you",
            things: [
                SceneThing(id: "server", label: "Backdesk Core", sub: "24/7 systemd · wire live", state: .working, kind: "node", icon: "server", body: "entity run --no-senses --wire · 14.5 GB RAM · 3 sessions active"),
                SceneThing(id: "ravi", label: "Ravi", sub: "Telegram", state: .needs, kind: "person", body: "Can you confirm the webhook endpoint is live?", open: true),
                SceneThing(id: "draft", label: "Draft Reply", sub: "Outward message · ✓ gated", state: .idle, kind: "message", body: "Webhook is live on backdesk and verified."),
                SceneThing(id: "plan", label: "Deploy Plan", sub: "backdesk · 0 $/mo · reversible", state: .done, kind: "plan"),
            ],
            edges: [SceneEdge("server", "ravi"), SceneEdge("ravi", "draft"), SceneEdge("plan", "server")],
            choices: [
                Choice(id: "send_reply", label: "Send Reply", icon: "yes"),
                Choice(id: "revise", label: "Revise", icon: "talk"),
                Choice(id: "skip", label: "Not Now", icon: "no"),
            ]
        )))

        // Exercise a deterministic TouchKernel gesture (tap 'server') so Undo is live too
        _ = ctrl.performGesture(GestureInput(gesture: .tap, id: "server"))

        // 1. iPad Pro 11" Split Workbench — Scene + Sessions Rail + Voice Dock
        ctrl.selectedTab = .scene
        try renderWindow(RootWorkspaceView(controller: ctrl), size: CGSize(width: 1194, height: 834), to: outDir.appendingPathComponent("1-ipad-workbench-scene.png"))

        // 2. iPad Pro 11" Split Workbench — Open Session Live Transcript + Approve/Continue Bar
        ctrl.selectedSessionKey = sWaiting.key
        ctrl.selectedTab = .sessions
        try renderWindow(RootWorkspaceView(controller: ctrl), size: CGSize(width: 1194, height: 834), to: outDir.appendingPathComponent("2-ipad-session-transcript.png"))

        // 3. iPhone 16 Pro — Scene Canvas + ✓ Outward Gate + Voice Dock
        ctrl.selectedTab = .scene
        try renderWindow(RootWorkspaceView(controller: ctrl), size: CGSize(width: 393, height: 852), to: outDir.appendingPathComponent("3-iphone-scene.png"))

        // 4. iPhone 16 Pro — Sessions List (Limited / Waiting / Running)
        ctrl.selectedSessionKey = nil
        ctrl.selectedTab = .sessions
        try renderWindow(RootWorkspaceView(controller: ctrl), size: CGSize(width: 393, height: 852), to: outDir.appendingPathComponent("4-iphone-sessions-list.png"))

        // 5. iPhone 16 Pro — Session Detail (Waiting + Approve ✓ + Steer + Continue…)
        ctrl.selectedSessionKey = sWaiting.key
        ctrl.selectedTab = .sessions
        try renderWindow(RootWorkspaceView(controller: ctrl), size: CGSize(width: 393, height: 852), to: outDir.appendingPathComponent("5-iphone-session-detail.png"))

        // 6. iPhone 16 Pro — Connection & Node Identity Settings (Direct WS + iroh seam + Face models)
        try renderWindow(ConnectionSettingsView(controller: ctrl), size: CGSize(width: 393, height: 852), to: outDir.appendingPathComponent("6-iphone-settings.png"))

        print("Rendered 6 screenshots to \(outDir.path)")
        #endif
    }

    #if os(macOS)
    @MainActor
    private static func renderWindow<V: View>(_ view: V, size: CGSize, to url: URL) throws {
        let root = view
            .frame(width: size.width, height: size.height)
            .background(EntityTheme.bg)
            .environment(\.colorScheme, .dark)

        let hosting = NSHostingView(rootView: root)
        hosting.frame = NSRect(origin: .zero, size: size)
        hosting.appearance = NSAppearance(named: .darkAqua)

        let window = NSWindow(
            contentRect: NSRect(origin: CGPoint(x: -4000, y: -4000), size: size),
            styleMask: [.borderless],
            backing: .buffered,
            defer: false
        )
        window.appearance = NSAppearance(named: .darkAqua)
        window.backgroundColor = NSColor(EntityTheme.bg)
        window.contentView = hosting
        window.layoutIfNeeded()
        hosting.layoutSubtreeIfNeeded()
        RunLoop.current.run(until: Date().addingTimeInterval(0.08))

        guard let rep = hosting.bitmapImageRepForCachingDisplay(in: hosting.bounds) else {
            throw NSError(domain: "SnapshotHarness", code: 1, userInfo: [NSLocalizedDescriptionKey: "No bitmap rep for \(url.lastPathComponent)"])
        }
        hosting.cacheDisplay(in: hosting.bounds, to: rep)
        guard let png = rep.representation(using: .png, properties: [:]) else {
            throw NSError(domain: "SnapshotHarness", code: 2, userInfo: [NSLocalizedDescriptionKey: "PNG encoding failed"])
        }
        try png.write(to: url)
        window.orderOut(nil)
    }
    #endif
}
