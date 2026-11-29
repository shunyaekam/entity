import EntityNodeKit
import SwiftUI

/// Adaptive industrial root workspace:
/// - iPad / Wide layout (`width >= 780`): split workbench — live Sessions rail on the left,
///   Scene canvas or active Session transcript on the right, persistent Voice + Command dock underneath.
/// - iPhone / Compact layout: top telemetry bar, Scene / Sessions / Log workspace, bottom Voice dock + switcher.
public struct RootWorkspaceView: View {
    @Bindable public var controller: NodeController

    public init(controller: NodeController) {
        self.controller = controller
    }

    public var body: some View {
        GeometryReader { geo in
            let wide = geo.size.width >= 780
            VStack(spacing: 0) {
                topTelemetryBar(wide: wide)

                if wide {
                    iPadSplitWorkbench
                } else {
                    iPhoneCompactWorkbench
                }

                VoiceDockView(controller: controller)

                if !wide {
                    compactTabBar
                }
            }
            .background(EntityTheme.bg)
            .preferredColorScheme(.dark)
            .sheet(isPresented: $controller.showingSettings) {
                ConnectionSettingsView(controller: controller)
            }
        }
    }

    // MARK: - Top Telemetry Bar

    private func topTelemetryBar(wide: Bool) -> some View {
        HStack(spacing: 10) {
            // Connection status + node badge
            Button {
                controller.showingSettings = true
            } label: {
                HStack(spacing: 7) {
                    Circle()
                        .fill(connectionColor)
                        .frame(width: 8, height: 8)
                        .shadow(color: connectionColor.opacity(0.75), radius: 5)
                    Text(controller.identity.name)
                        .font(.system(size: 12, weight: .bold, design: .monospaced))
                        .foregroundStyle(EntityTheme.ink)
                    Text("· \(controller.connectionState.label)")
                        .font(.system(size: 11, design: .monospaced))
                        .foregroundStyle(EntityTheme.inkMuted)
                        .lineLimit(1)
                }
                .padding(.horizontal, 9)
                .padding(.vertical, 5)
                .background(Capsule().fill(EntityTheme.elevated).overlay(Capsule().stroke(EntityTheme.hairline, lineWidth: 1)))
            }
            .buttonStyle(.plain)
            .accessibilityIdentifier("connection-status-button")

            Spacer()

            // Live session telemetry counters
            HStack(spacing: 8) {
                if controller.sessions.runningCount > 0 {
                    telemetryChip("▶ \(controller.sessions.runningCount)", color: EntityTheme.cyan)
                }
                if controller.sessions.waitingCount > 0 {
                    telemetryChip("◆ \(controller.sessions.waitingCount)", color: EntityTheme.amber)
                }
                if controller.sessions.limitedCount + controller.sessions.failedCount > 0 {
                    telemetryChip("■ \(controller.sessions.limitedCount + controller.sessions.failedCount)", color: EntityTheme.crimson)
                }
            }

            if wide {
                // Quick workspace mode toggle on iPad (Scene vs open Session vs Debug Event Log)
                HStack(spacing: 4) {
                    modePill(.scene, title: "Scene")
                    modePill(.sessions, title: "Session")
                    modePill(.debug, title: "Log")
                }
                .padding(3)
                .background(RoundedRectangle(cornerRadius: 8).fill(EntityTheme.bg).overlay(RoundedRectangle(cornerRadius: 8).stroke(EntityTheme.hairline, lineWidth: 1)))
            }

            Button {
                controller.showingSettings = true
            } label: {
                Image(systemName: "slider.horizontal.3")
                    .font(.system(size: 13, weight: .semibold))
                    .foregroundStyle(EntityTheme.inkMuted)
                    .padding(6)
                    .background(RoundedRectangle(cornerRadius: 7).fill(EntityTheme.elevated))
            }
            .buttonStyle(.plain)
            .accessibilityIdentifier("settings-button")
        }
        .padding(.horizontal, 12)
        .padding(.vertical, 8)
        .background(EntityTheme.surface)
        .overlay(alignment: .bottom) { Divider().overlay(EntityTheme.hairline) }
    }

    private var connectionColor: Color {
        switch controller.connectionState {
        case .connected: return EntityTheme.emerald
        case .connecting, .reconnecting: return EntityTheme.amber
        case .disconnected: return EntityTheme.crimson
        }
    }

    private func telemetryChip(_ text: String, color: Color) -> some View {
        Text(text)
            .font(.system(size: 10.5, weight: .bold, design: .monospaced))
            .foregroundStyle(color)
            .padding(.horizontal, 7)
            .padding(.vertical, 3)
            .background(Capsule().fill(color.opacity(0.14)))
    }

    private func modePill(_ tab: WorkspaceTab, title: String) -> some View {
        let active = controller.selectedTab == tab
        return Button {
            controller.selectedTab = tab
        } label: {
            Text(title)
                .font(.system(size: 11, weight: .bold, design: .monospaced))
                .foregroundStyle(active ? EntityTheme.bg : EntityTheme.inkMuted)
                .padding(.horizontal, 10)
                .padding(.vertical, 4)
                .background(RoundedRectangle(cornerRadius: 6).fill(active ? EntityTheme.cyan : Color.clear))
        }
        .buttonStyle(.plain)
    }

    // MARK: - iPad Split Workbench

    private var iPadSplitWorkbench: some View {
        HStack(spacing: 0) {
            // Left rail: live Sessions list
            SessionsListView(controller: controller) { session in
                controller.openSession(session)
            }
            .frame(width: 340)
            .overlay(alignment: .trailing) { Divider().overlay(EntityTheme.hairline) }

            // Primary right surface: Scene canvas, selected Session live transcript, or Debug event log
            Group {
                switch controller.selectedTab {
                case .scene:
                    SceneCanvasView(controller: controller)
                case .sessions:
                    if let key = controller.selectedSessionKey, let s = controller.sessions.session(forKey: key) {
                        SessionDetailView(controller: controller, session: s, onBack: {
                            controller.selectedTab = .scene
                        })
                    } else if let first = controller.sessions.filteredSessions.first {
                        SessionDetailView(controller: controller, session: first, onBack: {
                            controller.selectedTab = .scene
                        })
                    } else {
                        SceneCanvasView(controller: controller)
                    }
                case .debug:
                    EventDebugLogView(controller: controller)
                }
            }
            .frame(maxWidth: .infinity, maxHeight: .infinity)
        }
    }

    // MARK: - iPhone Compact Workbench

    @ViewBuilder
    private var iPhoneCompactWorkbench: some View {
        switch controller.selectedTab {
        case .scene:
            SceneCanvasView(controller: controller)
        case .sessions:
            if let key = controller.selectedSessionKey, let s = controller.sessions.session(forKey: key) {
                SessionDetailView(controller: controller, session: s, onBack: {
                    controller.selectedSessionKey = nil
                })
            } else {
                SessionsListView(controller: controller) { session in
                    controller.openSession(session)
                }
            }
        case .debug:
            EventDebugLogView(controller: controller)
        }
    }

    private var compactTabBar: some View {
        HStack(spacing: 0) {
            compactTabButton(.scene, icon: "square.grid.2x2", badge: controller.scene.things.filter { $0.state == .needs }.count, badgeColor: EntityTheme.amber)
            compactTabButton(.sessions, icon: "terminal", badge: controller.sessions.needsYouCount, badgeColor: controller.sessions.limitedCount > 0 ? EntityTheme.crimson : EntityTheme.amber)
            compactTabButton(.debug, icon: "list.bullet.rectangle", badge: 0, badgeColor: EntityTheme.cyan)
        }
        .padding(.vertical, 6)
        .background(EntityTheme.bg)
        .overlay(alignment: .top) { Divider().overlay(EntityTheme.hairline) }
    }

    private func compactTabButton(_ tab: WorkspaceTab, icon: String, badge: Int, badgeColor: Color) -> some View {
        let active = controller.selectedTab == tab
        return Button {
            if tab == .sessions && controller.selectedTab == .sessions {
                controller.selectedSessionKey = nil
            }
            controller.selectedTab = tab
        } label: {
            VStack(spacing: 3) {
                ZStack(alignment: .topTrailing) {
                    Image(systemName: icon)
                        .font(.system(size: 16, weight: .semibold))
                    if badge > 0 {
                        Text("\(badge)")
                            .font(.system(size: 8.5, weight: .bold, design: .monospaced))
                            .foregroundStyle(EntityTheme.bg)
                            .padding(.horizontal, 4)
                            .padding(.vertical, 1)
                            .background(Capsule().fill(badgeColor))
                            .offset(x: 10, y: -5)
                    }
                }
                Text(tab.rawValue)
                    .font(.system(size: 10, weight: .semibold, design: .monospaced))
            }
            .foregroundStyle(active ? EntityTheme.cyan : EntityTheme.inkMuted)
            .frame(maxWidth: .infinity)
        }
        .buttonStyle(.plain)
        .accessibilityIdentifier("tab-\(tab.rawValue.lowercased())")
    }
}

/// Debug layer (`docs/vision.md`: raw events live here, never cluttering the main canvas).
public struct EventDebugLogView: View {
    @Bindable public var controller: NodeController

    public init(controller: NodeController) {
        self.controller = controller
    }

    public var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            HStack {
                Text("EVENT LOG (\(controller.recentEvents.count))")
                    .font(.system(size: 10.5, weight: .bold, design: .monospaced))
                    .foregroundStyle(EntityTheme.inkMuted)
                Spacer()
                if let err = controller.lastMindError {
                    Text(err)
                        .font(.system(size: 10, design: .monospaced))
                        .foregroundStyle(EntityTheme.crimson)
                        .lineLimit(1)
                }
            }
            .padding(10)
            .background(EntityTheme.surface)
            .overlay(alignment: .bottom) { Divider().overlay(EntityTheme.hairline) }

            ScrollView {
                LazyVStack(alignment: .leading, spacing: 6) {
                    ForEach(controller.recentEvents.reversed()) { ev in
                        VStack(alignment: .leading, spacing: 2) {
                            HStack(spacing: 6) {
                                Text(ev.kind)
                                    .font(.system(size: 11, weight: .bold, design: .monospaced))
                                    .foregroundStyle(EntityTheme.cyan)
                                Text("\(ev.node) · \(ev.source)")
                                    .font(.system(size: 10, design: .monospaced))
                                    .foregroundStyle(EntityTheme.inkDim)
                                Spacer()
                                Text(EntityTheme.relativeAge(from: ev.time))
                                    .font(.system(size: 10, design: .monospaced))
                                    .foregroundStyle(EntityTheme.inkDim)
                            }
                            Text(ev.body.compactJSON)
                                .font(.system(size: 10.5, design: .monospaced))
                                .foregroundStyle(EntityTheme.inkMuted)
                                .lineLimit(3)
                        }
                        .padding(8)
                        .background(RoundedRectangle(cornerRadius: 7).fill(EntityTheme.surface))
                    }
                }
                .padding(10)
            }
        }
        .background(EntityTheme.bg)
    }
}
