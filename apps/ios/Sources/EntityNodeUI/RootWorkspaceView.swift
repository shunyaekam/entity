import EntityNodeKit
import SwiftUI

/// High-throughput, low-text, industrial-personal root surface:
/// - Default view on both iPhone and iPad is the full-bleed living Presence + Spatial Canvas.
/// - One tap opens the industrial Workbench (live coding-agent Sessions + raw Event Log):
///   a collapsible left rail on iPad, or a dark obsidian sheet on iPhone.
/// - Zero noisy bottom tab chrome.
public struct RootWorkspaceView: View {
    @Bindable public var controller: NodeController

    public init(controller: NodeController) {
        self.controller = controller
    }

    public var body: some View {
        GeometryReader { geo in
            let wide = geo.size.width >= 780
            VStack(spacing: 0) {
                topHudBar(wide: wide)

                if wide {
                    iPadWorkbench
                } else {
                    SceneCanvasView(controller: controller)
                }

                VoiceDockView(controller: controller)
            }
            .background(EntityTheme.bg)
            .preferredColorScheme(.dark)
            .sheet(isPresented: $controller.showingSettings) {
                ConnectionSettingsView(controller: controller)
            }
            .sheet(isPresented: Binding(
                get: { !wide && controller.showingWorkbench },
                set: { controller.showingWorkbench = $0 }
            )) {
                CompactWorkbenchSheet(controller: controller)
                    .preferredColorScheme(.dark)
            }
        }
    }

    // MARK: - Minimal Industrial Top HUD

    private func topHudBar(wide: Bool) -> some View {
        HStack(spacing: 8) {
            // Connection pulse + node name
            Button {
                controller.showingSettings = true
            } label: {
                HStack(spacing: 6) {
                    Circle()
                        .fill(connectionColor)
                        .frame(width: 7, height: 7)
                        .shadow(color: connectionColor.opacity(0.8), radius: 5)
                    Text(controller.identity.name)
                        .font(.system(size: 11.5, weight: .bold, design: .monospaced))
                        .foregroundStyle(EntityTheme.ink)
                    if !controller.connectionState.isConnected {
                        Text("· \(controller.connectionState.label)")
                            .font(.system(size: 10.5, design: .monospaced))
                            .foregroundStyle(EntityTheme.inkMuted)
                            .lineLimit(1)
                    }
                }
                .padding(.horizontal, 9)
                .padding(.vertical, 5)
                .background(
                    Capsule()
                        .fill(EntityTheme.surface.opacity(0.85))
                        .overlay(Capsule().stroke(EntityTheme.hairline.opacity(0.8), lineWidth: 1))
                )
            }
            .buttonStyle(.plain)
            .accessibilityIdentifier("connection-status-button")

            Spacer(minLength: 4)

            // Earned-color telemetry pills (only shown when non-zero; 1 tap jumps to Sessions)
            HStack(spacing: 5) {
                if controller.sessions.runningCount > 0 {
                    telemetryButton("▶ \(controller.sessions.runningCount)", color: EntityTheme.cyan)
                }
                if controller.sessions.waitingCount > 0 {
                    telemetryButton("◆ \(controller.sessions.waitingCount)", color: EntityTheme.amber)
                }
                if controller.sessions.limitedCount + controller.sessions.failedCount > 0 {
                    telemetryButton("■ \(controller.sessions.limitedCount + controller.sessions.failedCount)", color: EntityTheme.crimson)
                }
            }

            // One-tap Industrial Workbench toggle (Sessions & Event Log)
            Button {
                withAnimation(.spring(response: 0.26, dampingFraction: 0.86)) {
                    if wide {
                        controller.showingWorkbench.toggle()
                        if !controller.showingWorkbench {
                            controller.selectedTab = .scene
                        }
                    } else {
                        if controller.selectedTab == .scene {
                            controller.selectedTab = .sessions
                        }
                        controller.showingWorkbench = true
                    }
                }
            } label: {
                HStack(spacing: 5) {
                    Image(systemName: "terminal")
                        .font(.system(size: 11.5, weight: .semibold))
                    if wide {
                        Text("Sessions")
                            .font(.system(size: 11, weight: .bold, design: .monospaced))
                    }
                    if controller.sessions.needsYouCount > 0 {
                        Text("\(controller.sessions.needsYouCount)")
                            .font(.system(size: 9.5, weight: .bold, design: .monospaced))
                            .foregroundStyle(EntityTheme.bg)
                            .padding(.horizontal, 5)
                            .padding(.vertical, 1)
                            .background(Capsule().fill(controller.sessions.limitedCount > 0 ? EntityTheme.crimson : EntityTheme.amber))
                    }
                }
                .foregroundStyle(controller.showingWorkbench ? EntityTheme.bg : EntityTheme.inkMuted)
                .padding(.horizontal, 9)
                .padding(.vertical, 5.5)
                .background(
                    Capsule()
                        .fill(controller.showingWorkbench ? EntityTheme.cyan : EntityTheme.surface.opacity(0.85))
                        .overlay(Capsule().stroke(controller.showingWorkbench ? Color.clear : EntityTheme.hairline.opacity(0.8), lineWidth: 1))
                )
            }
            .buttonStyle(.plain)
            .accessibilityIdentifier("workbench-toggle-button")

            Button {
                controller.showingSettings = true
            } label: {
                Image(systemName: "slider.horizontal.3")
                    .font(.system(size: 12, weight: .semibold))
                    .foregroundStyle(EntityTheme.inkMuted)
                    .padding(6.5)
                    .background(
                        Circle()
                            .fill(EntityTheme.surface.opacity(0.85))
                            .overlay(Circle().stroke(EntityTheme.hairline.opacity(0.8), lineWidth: 1))
                    )
            }
            .buttonStyle(.plain)
            .accessibilityIdentifier("settings-button")
        }
        .padding(.horizontal, 12)
        .padding(.vertical, 7)
        .background(EntityTheme.bg.opacity(0.92))
    }

    private var connectionColor: Color {
        switch controller.connectionState {
        case .connected: return controller.isThinking ? EntityTheme.cyan : EntityTheme.emerald
        case .connecting, .reconnecting: return EntityTheme.amber
        case .disconnected: return EntityTheme.crimson
        }
    }

    private func telemetryButton(_ text: String, color: Color) -> some View {
        Button {
            controller.selectedTab = .sessions
            withAnimation(.spring(response: 0.26, dampingFraction: 0.86)) {
                controller.showingWorkbench = true
            }
        } label: {
            Text(text)
                .font(.system(size: 10.5, weight: .bold, design: .monospaced))
                .foregroundStyle(color)
                .padding(.horizontal, 7)
                .padding(.vertical, 3.5)
                .background(Capsule().fill(color.opacity(0.14)))
        }
        .buttonStyle(.plain)
    }

    // MARK: - iPad Collapsible Workbench

    private var iPadWorkbench: some View {
        HStack(spacing: 0) {
            if controller.showingWorkbench {
                VStack(spacing: 0) {
                    HStack(spacing: 4) {
                        railModePill(.sessions, title: "Sessions")
                        railModePill(.debug, title: "Log")
                        Spacer()
                        Button {
                            withAnimation(.spring(response: 0.26, dampingFraction: 0.86)) {
                                controller.showingWorkbench = false
                                controller.selectedTab = .scene
                            }
                        } label: {
                            Image(systemName: "sidebar.left")
                                .font(.system(size: 12, weight: .semibold))
                                .foregroundStyle(EntityTheme.inkMuted)
                                .padding(5)
                        }
                        .buttonStyle(.plain)
                    }
                    .padding(.horizontal, 10)
                    .padding(.vertical, 7)
                    .background(EntityTheme.surface)
                    .overlay(alignment: .bottom) { Divider().overlay(EntityTheme.hairline) }

                    if controller.selectedTab == .debug {
                        EventDebugLogView(controller: controller)
                    } else {
                        SessionsListView(controller: controller) { session in
                            controller.openSession(session)
                        }
                    }
                }
                .frame(width: 340)
                .overlay(alignment: .trailing) { Divider().overlay(EntityTheme.hairline) }
                .transition(.move(edge: .leading).combined(with: .opacity))
            }

            // Primary surface: full-bleed Scene canvas or active Session transcript
            Group {
                if controller.showingWorkbench,
                   controller.selectedTab == .sessions,
                   let key = controller.selectedSessionKey,
                   let s = controller.sessions.session(forKey: key) {
                    SessionDetailView(controller: controller, session: s, onBack: {
                        controller.selectedSessionKey = nil
                        controller.selectedTab = .scene
                    })
                } else {
                    SceneCanvasView(controller: controller)
                }
            }
            .frame(maxWidth: .infinity, maxHeight: .infinity)
        }
    }

    private func railModePill(_ tab: WorkspaceTab, title: String) -> some View {
        let active = controller.selectedTab == tab || (tab == .sessions && controller.selectedTab == .scene)
        return Button {
            controller.selectedTab = tab
        } label: {
            Text(title)
                .font(.system(size: 11, weight: .bold, design: .monospaced))
                .foregroundStyle(active ? EntityTheme.bg : EntityTheme.inkMuted)
                .padding(.horizontal, 9)
                .padding(.vertical, 4)
                .background(RoundedRectangle(cornerRadius: 6).fill(active ? EntityTheme.cyan : Color.clear))
        }
        .buttonStyle(.plain)
    }
}

/// iPhone / compact industrial workbench drawer (Sessions + raw Event Log), 1 tap away from the living canvas.
private struct CompactWorkbenchSheet: View {
    @Bindable var controller: NodeController
    @Environment(\.dismiss) private var dismiss

    var body: some View {
        VStack(spacing: 0) {
            HStack(spacing: 8) {
                HStack(spacing: 3) {
                    sheetPill(.sessions, title: "Sessions")
                    sheetPill(.debug, title: "Log")
                }
                .padding(3)
                .background(
                    RoundedRectangle(cornerRadius: 8)
                        .fill(EntityTheme.bg)
                        .overlay(RoundedRectangle(cornerRadius: 8).stroke(EntityTheme.hairline, lineWidth: 1))
                )

                Spacer()

                Button {
                    dismiss()
                } label: {
                    Image(systemName: "xmark")
                        .font(.system(size: 12, weight: .bold))
                        .foregroundStyle(EntityTheme.inkMuted)
                        .padding(7)
                        .background(Circle().fill(EntityTheme.elevated))
                }
                .buttonStyle(.plain)
            }
            .padding(.horizontal, 12)
            .padding(.vertical, 10)
            .background(EntityTheme.surface)
            .overlay(alignment: .bottom) { Divider().overlay(EntityTheme.hairline) }

            if controller.selectedTab == .debug {
                EventDebugLogView(controller: controller)
            } else if let key = controller.selectedSessionKey, let s = controller.sessions.session(forKey: key) {
                SessionDetailView(controller: controller, session: s, onBack: {
                    controller.selectedSessionKey = nil
                })
            } else {
                SessionsListView(controller: controller) { session in
                    controller.openSession(session)
                }
            }
        }
        .background(EntityTheme.bg)
    }

    private func sheetPill(_ tab: WorkspaceTab, title: String) -> some View {
        let active = (tab == .debug && controller.selectedTab == .debug) || (tab == .sessions && controller.selectedTab != .debug)
        return Button {
            if tab == .sessions && controller.selectedTab == .sessions {
                controller.selectedSessionKey = nil
            }
            controller.selectedTab = tab
        } label: {
            Text(title)
                .font(.system(size: 11, weight: .bold, design: .monospaced))
                .foregroundStyle(active ? EntityTheme.bg : EntityTheme.inkMuted)
                .padding(.horizontal, 11)
                .padding(.vertical, 5)
                .background(RoundedRectangle(cornerRadius: 6).fill(active ? EntityTheme.cyan : Color.clear))
        }
        .buttonStyle(.plain)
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
