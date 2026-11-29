import Foundation
import UserNotifications

/// Structured local notification payload (clean seam so APNs / Live Activities / CallKit can attach later).
public struct NeedsYouNotification: Equatable, Sendable {
    public enum Kind: String, Sendable {
        case sceneNeeds = "scene.needs"
        case sessionWaiting = "session.waiting"
        case sessionLimited = "session.limited"
        case sessionFailed = "session.failed"
    }

    public var id: String
    public var kind: Kind
    public var title: String
    public var body: String
    public var targetId: String

    public init(id: String, kind: Kind, title: String, body: String, targetId: String) {
        self.id = id
        self.kind = kind
        self.title = title
        self.body = body
        self.targetId = targetId
    }
}

/// Protocol over `UNUserNotificationCenter` so notification scheduling is 100% unit-testable
/// and cleanly extensible for APNs remote push later.
public protocol NotificationDelivering: AnyObject, Sendable {
    func requestAuthorization() async -> Bool
    func deliver(_ note: NeedsYouNotification) async
}

/// Production local notification backend using `UNUserNotificationCenter`.
public final class LocalNotificationCenter: NotificationDelivering, @unchecked Sendable {
    public static let categoryNeedsYou = "ENTITY_NEEDS_YOU"
    public static let actionOpen = "ENTITY_OPEN"
    public static let actionApprove = "ENTITY_APPROVE"

    public init() {}

    public func registerCategories() {
        #if os(iOS)
        let open = UNNotificationAction(identifier: Self.actionOpen, title: "Open", options: [.foreground])
        let approve = UNNotificationAction(identifier: Self.actionApprove, title: "Review ✓", options: [.foreground])
        let cat = UNNotificationCategory(
            identifier: Self.categoryNeedsYou,
            actions: [approve, open],
            intentIdentifiers: [],
            options: [.customDismissAction]
        )
        UNUserNotificationCenter.current().setNotificationCategories([cat])
        #endif
    }

    public func requestAuthorization() async -> Bool {
        // Avoid touching UNUserNotificationCenter in headless CLI / swift test processes without a bundle identifier.
        guard Bundle.main.bundleIdentifier != nil else { return false }
        registerCategories()
        do {
            return try await UNUserNotificationCenter.current().requestAuthorization(options: [.alert, .sound, .badge])
        } catch {
            return false
        }
    }

    public func deliver(_ note: NeedsYouNotification) async {
        guard Bundle.main.bundleIdentifier != nil else { return }
        let content = UNMutableNotificationContent()
        content.title = note.title
        content.body = note.body
        content.sound = .default
        content.categoryIdentifier = Self.categoryNeedsYou
        content.userInfo = [
            "kind": note.kind.rawValue,
            "targetId": note.targetId,
        ]
        if #available(iOS 15.0, macOS 12.0, *) {
            content.interruptionLevel = note.kind == .sessionLimited || note.kind == .sessionFailed ? .timeSensitive : .active
        }
        let req = UNNotificationRequest(identifier: note.id, content: content, trigger: nil)
        try? await UNUserNotificationCenter.current().add(req)
    }
}

/// Deduplicated notifier that fires local notifications only on real state transitions into "needs you",
/// "limited", or "failed" — never spamming on unchanged scene refreshes.
@MainActor
public final class NeedsYouNotifier {
    public var enabled: Bool = true
    private let center: NotificationDelivering
    private var notifiedSceneIds: Set<String> = []
    private var notifiedSessionStates: [String: String] = [:]

    public init(center: NotificationDelivering = LocalNotificationCenter()) {
        self.center = center
    }

    public func requestPermission() async -> Bool {
        await center.requestAuthorization()
    }

    /// Inspect a new Scene and fire a local notification for each thing that freshly entered `.needs`.
    public func evaluate(scene: Scene) async {
        guard enabled else { return }
        let currentNeeds = Set(scene.things.filter { $0.state == .needs }.map(\.id))
        // Clear things no longer needing attention so a future transition can alert again.
        notifiedSceneIds = notifiedSceneIds.intersection(currentNeeds)
        for thing in scene.things where thing.state == .needs {
            guard !notifiedSceneIds.contains(thing.id) else { continue }
            notifiedSceneIds.insert(thing.id)
            let body = thing.body ?? thing.sub ?? scene.caption ?? "Needs your attention."
            let note = NeedsYouNotification(
                id: "scene-\(thing.id)",
                kind: .sceneNeeds,
                title: "\(thing.label) · needs you",
                body: String(body.prefix(160)),
                targetId: thing.id
            )
            await center.deliver(note)
        }
    }

    /// Fire a local notification for a session transition (waiting, limited, failed continue).
    public func evaluate(alert: SessionAlert) async {
        guard enabled else { return }
        switch alert {
        case .waiting(let s):
            guard notifiedSessionStates[s.key] != "waiting" else { return }
            notifiedSessionStates[s.key] = "waiting"
            await center.deliver(NeedsYouNotification(
                id: "session-waiting-\(s.key)",
                kind: .sessionWaiting,
                title: "\(s.engine.capitalized) waiting on you",
                body: s.displayTitle,
                targetId: s.key
            ))
        case .limited(let s):
            guard notifiedSessionStates[s.key] != "limited" else { return }
            notifiedSessionStates[s.key] = "limited"
            let why = s.limit.map { " (\($0))" } ?? ""
            await center.deliver(NeedsYouNotification(
                id: "session-limited-\(s.key)",
                kind: .sessionLimited,
                title: "\(s.engine.capitalized) hit limit\(why)",
                body: "Continue \(s.displayTitle) on another engine.",
                targetId: s.key
            ))
        case .continueFailed(let key, let title, let err):
            let stamp = "failed:\(err)"
            guard notifiedSessionStates[key] != stamp else { return }
            notifiedSessionStates[key] = stamp
            await center.deliver(NeedsYouNotification(
                id: "session-failed-\(key)",
                kind: .sessionFailed,
                title: "Session continue failed",
                body: "\(title): \(String(err.prefix(120)))",
                targetId: key
            ))
        }
    }

    public func clearSession(key: String) {
        notifiedSessionStates.removeValue(forKey: key)
    }
}
