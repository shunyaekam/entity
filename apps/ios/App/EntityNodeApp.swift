import EntityNodeKit
import EntityNodeUI
import SwiftUI
import UIKit
import UserNotifications

@main
struct EntityNodeApp: App {
    @UIApplicationDelegateAdaptor(EntityAppDelegate.self) private var appDelegate
    @Environment(\.scenePhase) private var scenePhase
    @State private var controller: NodeController

    init() {
        let defaultName = NodeIdentity.sanitize(UIDevice.current.name)
        let args = ProcessInfo.processInfo.arguments
        if args.contains("--smoke-demo") {
            let mock = MockTransport()
            let ctrl = NodeController(transport: mock, defaultNodeName: defaultName)
            SmokeFixtures.seed(into: mock)
            _controller = State(initialValue: ctrl)
        } else {
            _controller = State(initialValue: NodeController(defaultNodeName: defaultName))
        }
    }

    var body: some SwiftUI.Scene {
        WindowGroup {
            RootWorkspaceView(controller: controller)
                .task {
                    appDelegate.onNotificationTap = { kind, targetId in
                        Task { @MainActor in
                            controller.handleNotificationTap(kind: kind, targetId: targetId)
                        }
                    }
                    _ = await controller.notifier.requestPermission()
                    await controller.connect()
                }
                .onChange(of: scenePhase) { _, phase in
                    if phase == .active && !controller.connectionState.isConnected {
                        Task { await controller.connect() }
                    }
                }
        }
    }
}

final class EntityAppDelegate: NSObject, UIApplicationDelegate, UNUserNotificationCenterDelegate {
    var onNotificationTap: ((String, String) -> Void)?

    func application(
        _ application: UIApplication,
        didFinishLaunchingWithOptions launchOptions: [UIApplication.LaunchOptionsKey: Any]? = nil
    ) -> Bool {
        UNUserNotificationCenter.current().delegate = self
        return true
    }

    func userNotificationCenter(
        _ center: UNUserNotificationCenter,
        willPresent notification: UNNotification
    ) async -> UNNotificationPresentationOptions {
        [.banner, .sound, .list]
    }

    func userNotificationCenter(
        _ center: UNUserNotificationCenter,
        didReceive response: UNNotificationResponse
    ) async {
        let info = response.notification.request.content.userInfo
        let kind = info["kind"] as? String ?? ""
        let targetId = info["targetId"] as? String ?? ""
        if !targetId.isEmpty {
            onNotificationTap?(kind, targetId)
        }
    }
}

/// Deterministic fixture seed used ONLY when launched with `--smoke-demo` by XCUITest.
private enum SmokeFixtures {
    static func seed(into mock: MockTransport) {
        let now = Date()
        let s1 = Session(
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
        let s2 = Session(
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
        let s3 = Session(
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
        for s in [s1, s2, s3] {
            if let sv = JSONValue.from(s) {
                mock.emit(.event(EntityEvent(node: s.node, source: "sessions", kind: "session.seen", body: .object(["session": sv]))))
            }
        }
        mock.emit(.scene(EntityNodeKit.Scene(
            caption: "Deployment ready on backdesk. Approve outward reply?",
            status: "1 agent working · 1 thing needs you",
            things: [
                SceneThing(id: "server", label: "Backdesk Core", sub: "24/7 systemd · wire live", state: .working, kind: "node", icon: "server", body: "Running entity run --no-senses --wire on backdesk."),
                SceneThing(id: "ravi", label: "Ravi", sub: "Telegram", state: .needs, kind: "person", body: "Can you confirm the webhook endpoint is live?"),
                SceneThing(id: "draft", label: "Draft Reply", sub: "Outward message", state: .idle, kind: "message", body: "Webhook is live on backdesk and verified."),
            ],
            edges: [SceneEdge("server", "ravi"), SceneEdge("ravi", "draft")],
            choices: [
                Choice(id: "send_reply", label: "Send Reply", icon: "yes"),
                Choice(id: "skip", label: "Not Now", icon: "no"),
            ]
        )))
    }
}
