import EntityNodeKit
import SwiftUI

/// The work is the interface (docs/interface.md, mockups 8/9):
/// - Floor: every real project as its own object, instruments on it, agent hands tethered to it.
/// - Stage: one project's real artifact at full fidelity (status doc, open loops, hands, files).
/// - Scene: whatever the mind puts on screen takes the stage until you go back to the floor.
public struct RootWorkspaceView: View {
    @Bindable public var controller: NodeController
    @State private var floorPinned: Bool = false

    public init(controller: NodeController) {
        self.controller = controller
    }

    private var sceneHasThings: Bool {
        controller.scene.things.contains { ($0.z ?? 0) > TouchKernel.farZ }
    }

    private var showingScene: Bool { sceneHasThings && !floorPinned }

    public var body: some View {
        GeometryReader { geo in
            let wide = geo.size.width >= 780
            ZStack {
                EntityTheme.bg.ignoresSafeArea()
                if wide { iPadWorkbench } else { mainStage }
            }
            .overlay(alignment: .top) { floatingCornerHud(wide: wide) }
            .overlay(alignment: .bottom) { VoiceDockView(controller: controller) }
            .preferredColorScheme(.dark)
            .onChange(of: controller.scene.things.map(\.id)) { _, ids in
                if !ids.isEmpty { floorPinned = false }
            }
            .task { await controller.loadWorkspace() }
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

    @ViewBuilder
    private var mainStage: some View {
        if showingScene {
            SceneCanvasView(controller: controller)
                .transition(.opacity)
        } else if let project = controller.selectedProject {
            ProjectStageView(controller: controller, project: project)
                .transition(.opacity.combined(with: .scale(scale: 0.985)))
        } else {
            WorkbenchFloorView(controller: controller)
                .transition(.opacity)
        }
    }

    // MARK: - HUD: status · project strip · workbench

    private func floatingCornerHud(wide: Bool) -> some View {
        HStack(spacing: 8) {
            Button {
                controller.showingSettings = true
            } label: {
                HStack(spacing: 6) {
                    Circle()
                        .fill(connectionColor)
                        .frame(width: 7, height: 7)
                    if !controller.connectionState.isConnected {
                        Text(controller.connectionState.label)
                            .font(.system(size: 12, weight: .medium))
                            .foregroundStyle(EntityTheme.inkMuted)
                            .lineLimit(1)
                    }
                }
                .padding(.horizontal, 12)
                .frame(height: 36)
                .background(Capsule().fill(EntityTheme.surface.opacity(0.92)))
            }
            .buttonStyle(.plain)
            .accessibilityIdentifier("connection-status-button")

            ScrollView(.horizontal, showsIndicators: false) {
                HStack(spacing: 4) {
                    hudChip(title: "All", dot: nil, active: !showingScene && controller.selectedProjectId == nil) {
                        floorPinned = true
                        controller.selectedProjectId = nil
                    }
                    if sceneHasThings {
                        hudChip(title: "Live", dot: controller.isThinking ? EntityTheme.cyan : EntityTheme.ink, active: showingScene) {
                            floorPinned = false
                        }
                    }
                    ForEach(controller.workspace.projects.prefix(12)) { p in
                        hudChip(
                            title: p.name,
                            dot: p.state == "needs" || p.state == "working" ? EntityTheme.color(forProjectState: p.state) : nil,
                            active: !showingScene && controller.selectedProjectId == p.id
                        ) {
                            floorPinned = true
                            controller.selectedProjectId = p.id
                        }
                    }
                }
                .padding(4)
            }
            .background(Capsule().fill(EntityTheme.surface.opacity(0.92)))
            .clipShape(Capsule())
            .frame(maxWidth: 760)

            Button {
                withAnimation(.spring(response: 0.24, dampingFraction: 0.88)) {
                    if wide {
                        controller.showingWorkbench.toggle()
                        if !controller.showingWorkbench { controller.selectedTab = .scene }
                    } else {
                        if controller.selectedTab == .scene { controller.selectedTab = .sessions }
                        controller.showingWorkbench = true
                    }
                }
            } label: {
                ZStack(alignment: .topTrailing) {
                    Image(systemName: "terminal")
                        .font(.system(size: 13, weight: .medium))
                        .foregroundStyle(controller.showingWorkbench ? EntityTheme.bg : EntityTheme.inkMuted)
                        .frame(width: 36, height: 36)
                        .background(Circle().fill(controller.showingWorkbench ? EntityTheme.ink : EntityTheme.surface.opacity(0.92)))
                    if controller.sessions.needsYouCount > 0 && !controller.showingWorkbench {
                        Circle()
                            .fill(controller.sessions.limitedCount > 0 ? EntityTheme.crimson : EntityTheme.amber)
                            .frame(width: 8, height: 8)
                            .overlay(Circle().stroke(EntityTheme.bg, lineWidth: 1.5))
                            .offset(x: 1, y: -1)
                    }
                }
            }
            .buttonStyle(.plain)
            .accessibilityIdentifier("workbench-toggle-button")
        }
        .padding(.horizontal, 14)
        .padding(.top, 8)
    }

    private func hudChip(title: String, dot: Color?, active: Bool, action: @escaping () -> Void) -> some View {
        Button {
            withAnimation(.timingCurve(0.23, 1, 0.32, 1, duration: 0.32)) { action() }
        } label: {
            HStack(spacing: 6) {
                if let dot {
                    Circle().fill(dot).frame(width: 6, height: 6)
                }
                Text(title)
                    .font(.system(size: 13, weight: .medium))
                    .tracking(0.2)
                    .foregroundStyle(active ? EntityTheme.ink : EntityTheme.inkMuted)
                    .lineLimit(1)
            }
            .padding(.horizontal, 12)
            .frame(height: 28)
            .background(Capsule().fill(active ? EntityTheme.tintActive : Color.clear))
        }
        .buttonStyle(.plain)
    }

    private var connectionColor: Color {
        switch controller.connectionState {
        case .connected: return controller.isThinking ? EntityTheme.cyan : EntityTheme.inkMuted
        case .connecting, .reconnecting: return EntityTheme.amber
        case .disconnected: return EntityTheme.crimson
        }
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
                            withAnimation(.spring(response: 0.24, dampingFraction: 0.88)) {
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
                    .padding(.top, 52)
                    .padding(.bottom, 7)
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
                    mainStage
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

/// Compact industrial workbench drawer (Sessions + raw Event Log), 1 tap away from the living canvas.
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

// MARK: - Workbench Floor: every real project as an object, hands of light tethered to it

private struct HandAnchorKey: PreferenceKey {
    static let defaultValue: [String: CGRect] = [:]
    static func reduce(value: inout [String: CGRect], nextValue: () -> [String: CGRect]) {
        value.merge(nextValue(), uniquingKeysWith: { $1 })
    }
}

struct WorkbenchFloorView: View {
    @Bindable var controller: NodeController

    @State private var inspectedItem: InboxItem?

    private var ws: WorkspaceSnapshot { controller.workspace }

    var body: some View {
        GeometryReader { geo in
            let W = geo.size.width
            let H = geo.size.height
            let cx = W * 0.5
            let coreY = H * 0.67
            let rx = min(W * 0.37, 380)
            let ry = min(H * 0.28, 220)
            let ps = ws.projects
            let mail = Array(ws.inbox.prefix(3))

            ZStack {
                EntityTheme.bg.ignoresSafeArea()

                // Orbital guides + Bezier Hands of Light from Living Core -> spatial nodes (zero card grid!)
                TimelineView(.animation(minimumInterval: 1.0 / 30.0)) { tl in
                    let t = tl.date.timeIntervalSinceReferenceDate
                    Canvas { ctx, _ in
                        // Subtle orbital ellipses
                        for sc in [0.78, 1.0] {
                            let er = CGRect(x: cx - rx * sc, y: (coreY - 16) - ry * sc, width: rx * sc * 2, height: ry * sc * 2)
                            ctx.stroke(Path(ellipseIn: er), with: .color(.white.opacity(0.04)), lineWidth: 1)
                        }
                        // Hands of light to every project
                        for (i, pr) in ps.enumerated() {
                            let pt = nodePos(index: i, total: ps.count, state: pr.state, cx: cx, coreY: coreY, rx: rx, ry: ry)
                            let live = ws.hands(for: pr.id).first(where: \.isWorking)
                            let active = pr.state == "needs" || pr.state == "working" || live != nil
                            let col: Color = pr.state == "needs" ? EntityTheme.crimson
                                : (live.map { EntityTheme.engineColor($0.engine) } ?? (pr.state == "working" ? EntityTheme.cyan : EntityTheme.inkMuted))
                            let c1 = CGPoint(x: cx, y: coreY - (coreY - pt.y) * 0.55)
                            let c2 = CGPoint(x: pt.x, y: pt.y + (coreY - pt.y) * 0.32)
                            var path = Path()
                            path.move(to: CGPoint(x: cx, y: coreY))
                            path.addCurve(to: pt, control1: c1, control2: c2)
                            ctx.stroke(path, with: .color(col.opacity(active ? 0.52 : 0.16)), lineWidth: active ? 1.5 : 1)
                            if active {
                                let u = (t * 0.36 + Double(i) * 0.29).truncatingRemainder(dividingBy: 1)
                                let m = 1 - u
                                let bx = m*m*m*cx + 3*m*m*u*c1.x + 3*m*u*u*c2.x + u*u*u*pt.x
                                let by = m*m*m*coreY + 3*m*m*u*c1.y + 3*m*u*u*c2.y + u*u*u*pt.y
                                ctx.fill(Path(ellipseIn: CGRect(x: bx - 2.6, y: by - 2.6, width: 5.2, height: 5.2)), with: .color(col))
                            }
                        }
                    }
                }
                .allowsHitTesting(false)

                if let briefing = ws.worldModel?.briefing, !briefing.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
                    VStack(spacing: 8) {
                        Text(briefing)
                            .font(.system(size: 14, weight: .light))
                            .foregroundStyle(EntityTheme.ink)
                            .multilineTextAlignment(.center)
                            .lineLimit(2)
                        Rectangle().fill(EntityTheme.inkMuted.opacity(0.35)).frame(height: 0.5)
                    }
                    .frame(maxWidth: min(W - 40, 480))
                    .frame(maxHeight: .infinity, alignment: .top)
                    .padding(.top, 12)
                    .allowsHitTesting(false)
                }

                // Inbox halo satellites (top center)
                ForEach(Array(mail.enumerated()), id: \.element.id) { idx, item in
                    let mx = cx + CGFloat(idx - (mail.count - 1) / 2) * min(130, W * 0.28)
                    let my = max(ws.worldModel?.briefing.isEmpty == false ? 105 : 84, H * 0.14)
                    Button {
                        if item.canReply {
                            Task { await controller.sendSaid("Read Gmail thread \(item.id) from \(item.from) (\"\(item.subject)\") and show an editable draft reply waiting for my ✓.") }
                        } else if let project = ws.projects.first(where: { $0.id == item.linkedProject }) ?? ws.projects.first(where: { project in
                            ws.worldModel?.threads.contains(where: { $0.id == item.linkedProject && $0.projectId == project.id }) == true
                        }) {
                            withAnimation(.timingCurve(0.23, 1, 0.32, 1, duration: 0.3)) {
                                controller.selectedProjectId = project.id
                            }
                        } else {
                            inspectedItem = item
                        }
                    } label: {
                        HStack(spacing: 5) {
                            Circle().fill(EntityTheme.amber).frame(width: 6, height: 6)
                            VStack(alignment: .leading, spacing: 2) {
                                Text(item.subject)
                                    .font(.system(size: 11, weight: .medium))
                                    .foregroundStyle(EntityTheme.ink)
                                    .lineLimit(1)
                                Text(item.actionLabel.isEmpty ? (item.canReply ? "Draft reply" : "Inspect") : item.actionLabel)
                                    .font(.system(size: 9))
                                    .foregroundStyle(EntityTheme.inkMuted)
                                    .lineLimit(1)
                            }
                        }
                        .padding(.horizontal, 10)
                        .padding(.vertical, 6)
                        .frame(maxWidth: 165)
                        .background(Capsule().fill(EntityTheme.surface.opacity(0.88)).overlay(Capsule().stroke(EntityTheme.amber.opacity(0.35), lineWidth: 0.8)))
                    }
                    .buttonStyle(.plain)
                    .position(x: mx, y: my)
                }

                // Spatial Project Nodes directly in open obsidian space (tap to zoom into Full-Bleed Stage!)
                ForEach(Array(ps.enumerated()), id: \.element.id) { idx, pr in
                    let pt = nodePos(index: idx, total: ps.count, state: pr.state, cx: cx, coreY: coreY, rx: rx, ry: ry)
                    let col: Color = pr.state == "needs" ? EntityTheme.crimson
                        : pr.state == "working" ? EntityTheme.cyan
                        : pr.state == "active" ? EntityTheme.ink : EntityTheme.inkMuted
                    let big = pr.state == "needs" || pr.state == "working"
                    Button {
                        withAnimation(.timingCurve(0.23, 1, 0.32, 1, duration: 0.3)) {
                            controller.selectedProjectId = pr.id
                        }
                    } label: {
                        VStack(spacing: 4) {
                            Text(pr.name)
                                .font(.system(size: 11.5, weight: big ? .semibold : .medium))
                                .foregroundStyle(EntityTheme.ink.opacity(big ? 0.96 : 0.78))
                                .lineLimit(1)
                            ZStack {
                                if big {
                                    Circle().fill(col.opacity(0.22)).frame(width: 34, height: 34)
                                }
                                Circle()
                                    .fill(EntityTheme.surface)
                                    .frame(width: big ? 20 : 14, height: big ? 20 : 14)
                                    .overlay(Circle().stroke(col, lineWidth: big ? 1.8 : 1.2))
                                Circle()
                                    .fill(col)
                                    .frame(width: big ? 6 : 4.5, height: big ? 6 : 4.5)
                            }
                            Text(pr.gitBranch.isEmpty ? pr.age : pr.gitBranch)
                                .font(.system(size: 9.5, weight: .medium, design: .monospaced))
                                .foregroundStyle(big ? col : EntityTheme.inkDim)
                                .lineLimit(1)
                        }
                        .frame(maxWidth: 120)
                    }
                    .buttonStyle(.plain)
                    .position(pt)
                }

                // Living Particle Presence Core
                CoreSpark(active: controller.isThinking || ws.workingHands > 0 || !ps.isEmpty, thinking: controller.isThinking)
                    .frame(width: 68, height: 68)
                    .position(x: cx, y: coreY)
                    .allowsHitTesting(false)

                // Bottom-Right Floating Hero Tabular Numbers (gob.uixninja.com style — zero boxes!)
                VStack {
                    Spacer()
                    HStack(alignment: .bottom) {
                        VStack(alignment: .leading, spacing: 3) {
                            ForEach(ws.hands.prefix(3)) { h in
                                HStack(spacing: 6) {
                                    Circle().fill(EntityTheme.engineColor(h.engine)).frame(width: 5, height: 5)
                                    Text(h.projectName)
                                        .font(.system(size: 11, weight: .medium))
                                        .foregroundStyle(EntityTheme.inkMuted)
                                    Text(h.age)
                                        .font(.system(size: 10.5, design: .monospaced))
                                        .foregroundStyle(EntityTheme.inkDim)
                                }
                            }
                        }
                        Spacer()
                        HStack(spacing: 18) {
                            cornerNum("\(ps.count)", "projects", EntityTheme.ink)
                            cornerNum("\(ws.inbox.count)", "mail", ws.inbox.isEmpty ? EntityTheme.inkMuted : EntityTheme.amber)
                            cornerNum("\(ws.workingHands)", "live", ws.workingHands > 0 ? EntityTheme.cyan : EntityTheme.inkMuted)
                        }
                    }
                    .padding(.horizontal, 20)
                    .padding(.bottom, 92)
                }
                .allowsHitTesting(false)
            }
            .alert(item: $inspectedItem) { item in
                Alert(title: Text(item.subject), message: Text([item.from, item.date].filter { !$0.isEmpty }.joined(separator: " · ")), dismissButton: .default(Text("Done")))
            }
        }
    }

    private func nodePos(index: Int, total: Int, state: String, cx: CGFloat, coreY: CGFloat, rx: CGFloat, ry: CGFloat) -> CGPoint {
        let n = max(1, total)
        let span = Double.pi * 1.15
        let start = Double.pi + (Double.pi - span) / 2
        let angle = start + (n == 1 ? span / 2 : (Double(index) / Double(n - 1)) * span)
        let sc: CGFloat = (state == "needs" || state == "working") ? 0.78 : 1.0
        return CGPoint(x: cx + CGFloat(cos(angle)) * rx * sc, y: (coreY - 16) + CGFloat(sin(angle)) * ry * sc)
    }

    private func cornerNum(_ v: String, _ l: String, _ col: Color) -> some View {
        VStack(alignment: .trailing, spacing: 1) {
            Text(v)
                .font(.system(size: 24, weight: .regular))
                .monospacedDigit()
                .foregroundStyle(col)
            Text(l)
                .font(.system(size: 10, weight: .medium))
                .foregroundStyle(EntityTheme.inkDim)
        }
    }
}

/// One project drawn as an object: name, its own words, instruments, the hands on it.
private struct ProjectObjectCard: View {
    let project: WorkspaceProject
    let hands: [WorkspaceHand]

    private var accent: Color { EntityTheme.color(forProjectState: project.state) }
    private var earned: Bool { project.state == "needs" || project.state == "working" }

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            HStack(spacing: 8) {
                Text(project.domain.uppercased())
                    .font(.system(size: 11, weight: .medium))
                    .tracking(0.5)
                    .foregroundStyle(EntityTheme.inkMuted)
                    .padding(.horizontal, 8)
                    .frame(height: 22)
                    .background(RoundedRectangle(cornerRadius: 8).fill(EntityTheme.tintSoft))
                if earned {
                    HStack(spacing: 5) {
                        Circle().fill(accent).frame(width: 6, height: 6)
                        Text(project.state == "needs" ? "needs you" : "working")
                            .font(.system(size: 12, weight: .medium))
                            .foregroundStyle(accent)
                    }
                }
                Spacer()
                Text(project.age)
                    .font(.system(size: 12, weight: .medium))
                    .monospacedDigit()
                    .foregroundStyle(EntityTheme.inkDim)
            }

            VStack(alignment: .leading, spacing: 6) {
                Text(project.name)
                    .font(.system(size: 19, weight: .medium))
                    .tracking(-0.3)
                    .foregroundStyle(EntityTheme.ink)
                    .lineLimit(1)
                Text(project.summary)
                    .font(.system(size: 13.5))
                    .foregroundStyle(EntityTheme.inkMuted)
                    .lineSpacing(2)
                    .lineLimit(3)
                    .fixedSize(horizontal: false, vertical: true)
            }

            if let loop = project.openLoops.first {
                HStack(alignment: .top, spacing: 8) {
                    RoundedRectangle(cornerRadius: 1).fill(earned ? accent : EntityTheme.branch).frame(width: 2, height: 16)
                    Text(loop)
                        .font(.system(size: 12.5))
                        .foregroundStyle(EntityTheme.ink.opacity(0.85))
                        .lineLimit(2)
                }
            }

            HStack(spacing: 18) {
                ForEach(Array(project.metrics.prefix(3).enumerated()), id: \.offset) { _, m in
                    VStack(alignment: .leading, spacing: 1) {
                        Text(m.value)
                            .font(.system(size: 16, weight: .medium))
                            .monospacedDigit()
                            .foregroundStyle(EntityTheme.ink)
                        Text(m.label)
                            .font(.system(size: 11, weight: .medium))
                            .tracking(0.4)
                            .foregroundStyle(EntityTheme.inkDim)
                    }
                }
                Spacer(minLength: 0)
                if !hands.isEmpty {
                    HStack(spacing: -4) {
                        ForEach(hands.prefix(5)) { h in
                            Circle()
                                .fill(EntityTheme.engineColor(h.engine).opacity(h.isWorking ? 1 : 0.35))
                                .frame(width: 10, height: 10)
                                .overlay(Circle().stroke(EntityTheme.surface, lineWidth: 2))
                        }
                    }
                    Text("\(hands.count)")
                        .font(.system(size: 12, weight: .medium))
                        .monospacedDigit()
                        .foregroundStyle(EntityTheme.inkMuted)
                }
            }
        }
        .padding(18)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(
            RoundedRectangle(cornerRadius: 24, style: .continuous)
                .fill(EntityTheme.surface)
                .overlay(
                    RoundedRectangle(cornerRadius: 24, style: .continuous)
                        .stroke(earned ? accent.opacity(0.35) : Color.clear, lineWidth: 1)
                )
        )
        .contentShape(RoundedRectangle(cornerRadius: 24, style: .continuous))
    }
}

/// Hands of light: one curve from the core to each project that has a live hand (engine colour)
/// or needs you (amber). A bead runs along each live curve.
private struct HandTethers: View {
    let anchors: [String: CGRect]
    let core: CGPoint
    let projects: [WorkspaceProject]
    let hands: [WorkspaceHand]

    var body: some View {
        TimelineView(.animation(minimumInterval: 1.0 / 30.0, paused: anchors.isEmpty)) { tl in
            let t = tl.date.timeIntervalSinceReferenceDate
            Canvas { ctx, _ in
                for (i, p) in projects.enumerated() {
                    guard let r = anchors[p.id] else { continue }
                    let live = hands.first { $0.projectId == p.id && $0.isWorking }
                    let col = live.map { EntityTheme.engineColor($0.engine) } ?? EntityTheme.amber
                    let end = CGPoint(x: r.midX, y: r.maxY - 2)
                    let c1 = CGPoint(x: core.x, y: core.y - (core.y - end.y) * 0.55)
                    let c2 = CGPoint(x: end.x, y: end.y + (core.y - end.y) * 0.35)
                    var path = Path()
                    path.move(to: core)
                    path.addCurve(to: end, control1: c1, control2: c2)
                    ctx.stroke(path, with: .color(col.opacity(0.18)), style: StrokeStyle(lineWidth: 3, lineCap: .round))
                    ctx.stroke(path, with: .color(col.opacity(0.7)), style: StrokeStyle(lineWidth: 1, lineCap: .round))
                    if live != nil {
                        let u = (t * 0.45 + Double(i) * 0.37).truncatingRemainder(dividingBy: 1)
                        let pt = bezier(core, c1, c2, end, u)
                        ctx.fill(Path(ellipseIn: CGRect(x: pt.x - 2.5, y: pt.y - 2.5, width: 5, height: 5)), with: .color(col))
                    }
                }
            }
        }
    }

    private func bezier(_ p0: CGPoint, _ p1: CGPoint, _ p2: CGPoint, _ p3: CGPoint, _ t: Double) -> CGPoint {
        let u = 1 - t
        let a = u * u * u, b = 3 * u * u * t, c = 3 * u * t * t, d = t * t * t
        return CGPoint(x: a * p0.x + b * p1.x + c * p2.x + d * p3.x,
                       y: a * p0.y + b * p1.y + c * p2.y + d * p3.y)
    }
}

/// The one presence: a small particle core that the hands grow out of.
private struct CoreSpark: View {
    let active: Bool
    let thinking: Bool

    var body: some View {
        TimelineView(.animation(minimumInterval: 1.0 / 30.0, paused: !active)) { tl in
            let t = tl.date.timeIntervalSinceReferenceDate
            Canvas { ctx, size in
                let c = CGPoint(x: size.width / 2, y: size.height / 2)
                let glow = Gradient(colors: [EntityTheme.ice.opacity(thinking ? 0.35 : 0.18), .clear])
                ctx.fill(Path(ellipseIn: CGRect(origin: .zero, size: size)),
                         with: .radialGradient(glow, center: c, startRadius: 1, endRadius: size.width / 2))
                for k in 0..<22 {
                    let a = Double(k) * 2.399963 + t * (thinking ? 1.2 : 0.35)
                    let rr = 3 + 12 * sqrt(Double(k) / 22) * (1 + 0.12 * sin(t * 2 + Double(k)))
                    let pt = CGPoint(x: c.x + rr * cos(a), y: c.y + rr * sin(a))
                    ctx.fill(Path(ellipseIn: CGRect(x: pt.x - 1, y: pt.y - 1, width: 2, height: 2)),
                             with: .color(EntityTheme.ink.opacity(0.55 + 0.45 * sin(t + Double(k)))))
                }
                ctx.fill(Path(ellipseIn: CGRect(x: c.x - 2.5, y: c.y - 2.5, width: 5, height: 5)), with: .color(.white))
            }
        }
    }
}

// MARK: - Project Stage: the real artifact at full fidelity

struct ProjectStageView: View {
    @Bindable var controller: NodeController
    let project: WorkspaceProject
    @State private var expandedHand: String? = nil

    private var hands: [WorkspaceHand] { controller.workspace.hands(for: project.id) }
    private var accent: Color { EntityTheme.color(forProjectState: project.state) }

    var body: some View {
        GeometryReader { geo in
            let wide = geo.size.width >= 820
            ScrollView {
                VStack(alignment: .leading, spacing: 22) {
                    header
                    if wide {
                        HStack(alignment: .top, spacing: 16) {
                            VStack(spacing: 16) {
                                if !project.gitBranch.isEmpty || !project.gitDiff.isEmpty {
                                    gitArtifactPanel
                                }
                                documentPanel
                            }
                            .frame(maxWidth: .infinity)
                            VStack(spacing: 16) {
                                instrumentsPanel
                                handsPanel
                                filesPanel
                            }
                            .frame(width: 340)
                        }
                    } else {
                        instrumentsPanel
                        if !project.gitBranch.isEmpty || !project.gitDiff.isEmpty {
                            gitArtifactPanel
                        }
                        documentPanel
                        handsPanel
                        filesPanel
                    }
                }
                .frame(maxWidth: 1180)
                .padding(.horizontal, wide ? 28 : 14)
                .padding(.top, 64)
                .padding(.bottom, 150)
                .frame(maxWidth: .infinity)
            }
            .scrollDismissesKeyboard(.interactively)
            .background(EntityTheme.bg.ignoresSafeArea())
        }
    }

    private var header: some View {
        VStack(alignment: .leading, spacing: 10) {
            Button {
                withAnimation(.timingCurve(0.23, 1, 0.32, 1, duration: 0.32)) { controller.selectedProjectId = nil }
            } label: {
                HStack(spacing: 6) {
                    Image(systemName: "chevron.left").font(.system(size: 12, weight: .semibold))
                    Text("All projects").font(.system(size: 13, weight: .medium))
                }
                .foregroundStyle(EntityTheme.inkMuted)
                .padding(.horizontal, 12)
                .frame(height: 32)
                .background(Capsule().fill(EntityTheme.tintSubtle))
            }
            .buttonStyle(.plain)

            HStack(alignment: .firstTextBaseline, spacing: 12) {
                Text(project.name)
                    .font(.system(size: 32, weight: .medium))
                    .tracking(-0.8)
                    .foregroundStyle(EntityTheme.ink)
                if project.state == "needs" || project.state == "working" {
                    HStack(spacing: 5) {
                        Circle().fill(accent).frame(width: 7, height: 7)
                        Text(project.state == "needs" ? "needs you" : "working")
                            .font(.system(size: 13, weight: .medium))
                            .foregroundStyle(accent)
                    }
                }
            }
            Text("\(project.path) · \(project.machine)")
                .font(.system(size: 12, design: .monospaced))
                .foregroundStyle(EntityTheme.inkDim)

            ScrollView(.horizontal, showsIndicators: false) {
                HStack(spacing: 8) {
                    action("Run on Mac", "Execute on my MacBook inside \(project.path) (engine: auto with Claude->Codex handoff): inspect current git status/files, run the fastest verification check, and report concrete findings.")
                    action("Explore → Judge", "Run an AMS explore_judge pipeline (3 decoupled explorers + independent judge) on \(project.name).")
                    action("Brief me", "Brief me on where this stands, from the real files. Show it, few words.")
                    action("Compare", "Show the current approach against the best alternative, side by side, same instruments.")
                }
            }
        }
    }

    private func action(_ title: String, _ prompt: String) -> some View {
        Button {
            Task { await controller.work(on: project, prompt) }
        } label: {
            Text(title)
                .font(.system(size: 14, weight: .medium))
                .foregroundStyle(EntityTheme.ink)
                .padding(.horizontal, 16)
                .frame(height: 36)
                .background(Capsule().fill(EntityTheme.tintSoft))
        }
        .buttonStyle(.plain)
    }

    private var gitArtifactPanel: some View {
        panel(title: "Live Git · \(project.gitBranch.isEmpty ? "repo" : project.gitBranch) · \(project.gitDirty.isEmpty ? "clean" : "\(project.gitDirty.count) modified")") {
            VStack(alignment: .leading, spacing: 8) {
                if !project.gitDirty.isEmpty {
                    Text(project.gitDirty.prefix(8).joined(separator: "\n"))
                        .font(.system(size: 11.5, design: .monospaced))
                        .foregroundStyle(EntityTheme.amber)
                }
                if !project.gitDiff.isEmpty {
                    Text(String(project.gitDiff.prefix(1600)))
                        .font(.system(size: 11, design: .monospaced))
                        .foregroundStyle(EntityTheme.inkMuted)
                        .lineLimit(22)
                        .padding(10)
                        .frame(maxWidth: .infinity, alignment: .leading)
                        .background(RoundedRectangle(cornerRadius: 12).fill(EntityTheme.bg))
                }
            }
        }
    }

    private var documentPanel: some View {
        panel(title: project.statusDoc.isEmpty ? "Status" : project.statusDoc) {
            VStack(alignment: .leading, spacing: 16) {
                Text(project.summary)
                    .font(.system(size: 17))
                    .lineSpacing(4)
                    .foregroundStyle(EntityTheme.ink)
                    .fixedSize(horizontal: false, vertical: true)
                if !project.openLoops.isEmpty {
                    VStack(alignment: .leading, spacing: 2) {
                        Text("Open loops")
                            .font(.system(size: 12, weight: .medium))
                            .tracking(0.5)
                            .foregroundStyle(EntityTheme.inkMuted)
                            .padding(.bottom, 6)
                        ForEach(Array(project.openLoops.enumerated()), id: \.offset) { _, loop in
                            Button {
                                Task { await controller.work(on: project, "Take this open loop: \"\(loop)\". Plan it on the project and wait for my ✓ before outward acts.") }
                            } label: {
                                HStack(alignment: .top, spacing: 10) {
                                    RoundedRectangle(cornerRadius: 4)
                                        .stroke(EntityTheme.branch, lineWidth: 1.2)
                                        .frame(width: 16, height: 16)
                                        .padding(.top, 2)
                                    Text(loop)
                                        .font(.system(size: 14.5))
                                        .foregroundStyle(EntityTheme.ink.opacity(0.9))
                                        .multilineTextAlignment(.leading)
                                        .fixedSize(horizontal: false, vertical: true)
                                    Spacer(minLength: 0)
                                    Image(systemName: "arrow.up.right")
                                        .font(.system(size: 11, weight: .semibold))
                                        .foregroundStyle(EntityTheme.inkDim)
                                }
                                .padding(.vertical, 9)
                                .padding(.horizontal, 10)
                                .background(RoundedRectangle(cornerRadius: 12).fill(EntityTheme.tintSubtle))
                            }
                            .buttonStyle(.plain)
                        }
                    }
                }
            }
        }
    }

    private var instrumentsPanel: some View {
        panel(title: "Instruments") {
            HStack(alignment: .firstTextBaseline, spacing: 22) {
                ForEach(Array(project.metrics.enumerated()), id: \.offset) { _, m in
                    VStack(alignment: .leading, spacing: 2) {
                        Text(m.value)
                            .font(.system(size: 26, weight: .medium))
                            .tracking(-0.5)
                            .monospacedDigit()
                            .foregroundStyle(EntityTheme.ink)
                        Text(m.label)
                            .font(.system(size: 12, weight: .medium))
                            .foregroundStyle(EntityTheme.inkMuted)
                    }
                }
                Spacer(minLength: 0)
            }
        }
    }

    private var handsPanel: some View {
        panel(title: "Hands · \(hands.count)") {
            if hands.isEmpty {
                Text("No agent on this project.")
                    .font(.system(size: 13.5))
                    .foregroundStyle(EntityTheme.inkMuted)
            } else {
                VStack(spacing: 6) {
                    ForEach(hands.prefix(8)) { h in
                        let open = expandedHand == h.id
                        VStack(alignment: .leading, spacing: 6) {
                            HStack(spacing: 8) {
                                Circle()
                                    .fill(EntityTheme.engineColor(h.engine).opacity(h.isWorking ? 1 : 0.4))
                                    .frame(width: 7, height: 7)
                                Text("\(h.engine) · \(h.machine)")
                                    .font(.system(size: 11.5, weight: .medium, design: .monospaced))
                                    .foregroundStyle(EntityTheme.engineColor(h.engine))
                                Spacer()
                                Text(h.age)
                                    .font(.system(size: 11.5, weight: .medium))
                                    .monospacedDigit()
                                    .foregroundStyle(h.isWorking ? EntityTheme.cyan : EntityTheme.inkDim)
                            }
                            Text(h.title)
                                .font(.system(size: 13.5))
                                .foregroundStyle(EntityTheme.ink)
                                .lineLimit(open ? 4 : 2)
                            if open {
                                ForEach(Array(h.preview.enumerated()), id: \.offset) { _, line in
                                    Text(line)
                                        .font(.system(size: 11, design: .monospaced))
                                        .foregroundStyle(EntityTheme.inkMuted)
                                        .lineLimit(3)
                                }
                            }
                        }
                        .padding(12)
                        .background(RoundedRectangle(cornerRadius: 12).fill(open ? EntityTheme.tintSoft : EntityTheme.tintSubtle))
                        .contentShape(Rectangle())
                        .onTapGesture {
                            withAnimation(.easeOut(duration: 0.18)) { expandedHand = open ? nil : h.id }
                        }
                    }
                }
            }
        }
    }

    private var filesPanel: some View {
        panel(title: "Recently touched") {
            VStack(spacing: 0) {
                ForEach(Array(project.recentFiles.enumerated()), id: \.offset) { _, f in
                    HStack(spacing: 10) {
                        Image(systemName: f.dir ? "folder" : "doc.text")
                            .font(.system(size: 12))
                            .foregroundStyle(EntityTheme.inkDim)
                            .frame(width: 16)
                        Text(f.name)
                            .font(.system(size: 13.5))
                            .foregroundStyle(EntityTheme.ink.opacity(0.9))
                            .lineLimit(1)
                        Spacer()
                        Text(f.age)
                            .font(.system(size: 12, weight: .medium))
                            .monospacedDigit()
                            .foregroundStyle(EntityTheme.inkDim)
                    }
                    .padding(.vertical, 8)
                }
            }
        }
    }

    private func panel<Content: View>(title: String, @ViewBuilder content: () -> Content) -> some View {
        VStack(alignment: .leading, spacing: 14) {
            Text(title)
                .font(.system(size: 12, weight: .medium))
                .tracking(0.5)
                .foregroundStyle(EntityTheme.inkMuted)
            content()
        }
        .padding(20)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(RoundedRectangle(cornerRadius: 24, style: .continuous).fill(EntityTheme.surface))
    }
}
