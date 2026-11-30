import EntityNodeKit
import SwiftUI

/// Interactive spatial Scene + Living Presence canvas implementing the deterministic gesture grammar (`docs/interaction.md`):
/// - Blank/idle: deep obsidian radial field + reactive living Presence Core + crisp 1-line caption + glanceable live work chips.
/// - Active scene: things in true form, directed edges, TouchKernel gestures (tap/hold/drag/stack/flick/pinch/undo), and ✓ outward gate.
public struct SceneCanvasView: View {
    @Bindable public var controller: NodeController

    @State private var activeDragId: String? = nil
    @State private var activeDragOffset: CGSize = .zero
    @State private var lastGestureHint: String? = nil

    public init(controller: NodeController) {
        self.controller = controller
    }

    private var scene: EntityNodeKit.Scene { controller.scene }

    private var hasNeeds: Bool {
        scene.things.contains { $0.state == .needs } || controller.sessions.needsYouCount > 0
    }

    private var isVoiceActive: Bool {
        controller.voice.state == .listening || controller.voice.state == .speaking || controller.voice.state == .transcribing
    }

    private var primaryAccent: Color {
        if controller.isThinking || isVoiceActive { return EntityTheme.cyan }
        if hasNeeds { return EntityTheme.amber }
        return controller.connectionState.isConnected ? EntityTheme.cyan : EntityTheme.inkMuted
    }

    public var body: some View {
        VStack(spacing: 0) {
            // Sleek floating scene header only when things are on screen
            if !scene.things.isEmpty && (scene.caption != nil || scene.status != nil || controller.isThinking || controller.undoStack.canUndo || putAwayCount > 0) {
                sceneHeaderBar
            }

            GeometryReader { geo in
                let size = geo.size
                let positions = computePositions(in: size)

                ZStack {
                    AmbientPresenceField(
                        accent: primaryAccent,
                        energetic: controller.isThinking || isVoiceActive,
                        showDraftingTicks: !scene.things.isEmpty
                    )

                    if scene.things.isEmpty {
                        livingPresenceSurface
                    } else {
                        // Directed flow edges
                        Canvas { ctx, _ in
                            var livePositions = positions
                            if let dragId = activeDragId, let base = positions[dragId] {
                                livePositions[dragId] = CGPoint(x: base.x + activeDragOffset.width, y: base.y + activeDragOffset.height)
                            }
                            drawEdges(in: &ctx, positions: livePositions)
                        }
                        .allowsHitTesting(false)

                        // Things in true form, with TouchKernel gesture bindings
                        ForEach(orderedThings) { thing in
                            let basePos = positions[thing.id] ?? CGPoint(x: size.width / 2, y: size.height / 2)
                            let isDragging = activeDragId == thing.id
                            let dragDelta = isDragging ? activeDragOffset : .zero
                            let stackCount = TouchKernel.pile(on: thing.id, in: scene).count
                            let isFocused = scene.focus == thing.id
                            let isDimmed = scene.focus != nil && !isFocused

                            ThingFormView(
                                thing: thing,
                                isFocused: isFocused,
                                isDimmed: isDimmed,
                                stackCount: stackCount,
                                fetchBlob: { [controller] hash, thumb in
                                    await controller.fetchBlob(hash: hash, thumb: thumb)
                                }
                            )
                            .position(basePos)
                            .offset(dragDelta)
                            .transaction { txn in
                                if isDragging { txn.animation = nil }
                            }
                            .zIndex(zOrder(for: thing, isFocused: isFocused))
                            .gesture(
                                DragGesture(minimumDistance: 6)
                                    .onChanged { value in
                                        activeDragId = thing.id
                                        activeDragOffset = value.translation
                                    }
                                    .onEnded { value in
                                        let endPt = CGPoint(x: basePos.x + value.translation.width, y: basePos.y + value.translation.height)
                                        let vx = Double(value.velocity.width)
                                        let vy = Double(value.velocity.height)
                                        let over = hitTestThing(at: endPt, excluding: thing.id, positions: positions)
                                        let input = TouchKernel.classifyRelease(
                                            id: thing.id,
                                            stacked: thing.on != nil,
                                            releasePoint: (Double(endPt.x), Double(endPt.y)),
                                            velocityPtPerSec: (vx, vy),
                                            canvasSize: (Double(size.width), Double(size.height)),
                                            overThingId: over
                                        )
                                        activeDragId = nil
                                        activeDragOffset = .zero
                                        applyGesture(input, label: "\(input.gesture.rawValue) \(thing.label)")
                                    }
                            )
                            .simultaneousGesture(
                                TapGesture().onEnded {
                                    if activeDragId == nil {
                                        applyGesture(GestureInput(gesture: .tap, id: thing.id), label: "tap \(thing.label)")
                                    }
                                }
                            )
                            .simultaneousGesture(
                                LongPressGesture(minimumDuration: 0.45).onEnded { _ in
                                    if activeDragId == nil {
                                        applyGesture(GestureInput(gesture: .hold, id: thing.id), label: "focus \(thing.label)")
                                    }
                                }
                            )
                            .simultaneousGesture(
                                MagnifyGesture()
                                    .onEnded { value in
                                        let mag = value.magnification
                                        if mag > 1.18 {
                                            let g: HandGesture = stackCount > 0 ? .pullApart : .spread
                                            applyGesture(
                                                GestureInput(gesture: g, id: thing.id, x: Double(basePos.x / max(1, size.width)), y: Double(basePos.y / max(1, size.height))),
                                                label: "\(g.rawValue) \(thing.label)"
                                            )
                                        } else if mag < 0.85 {
                                            applyGesture(GestureInput(gesture: .pinch, id: thing.id), label: "pinch \(thing.label)")
                                        }
                                    }
                            )
                        }
                    }

                    // Bottom-left subtle gesture telemetry pill
                    if let hint = lastGestureHint, !scene.things.isEmpty {
                        VStack {
                            Spacer()
                            HStack {
                                Text("[hand] \(hint)")
                                    .font(.system(size: 10, weight: .medium, design: .monospaced))
                                    .foregroundStyle(EntityTheme.cyan)
                                    .padding(.horizontal, 9)
                                    .padding(.vertical, 4)
                                    .background(Capsule().fill(EntityTheme.surface.opacity(0.9)).overlay(Capsule().stroke(EntityTheme.hairline, lineWidth: 1)))
                                Spacer()
                            }
                            .padding(10)
                        }
                        .allowsHitTesting(false)
                    }
                }
                .contentShape(Rectangle())
            }
            .frame(maxWidth: .infinity, maxHeight: .infinity)

            // Outward action ✓ gate bar
            if !scene.choices.isEmpty {
                OutwardGateBar(choices: scene.choices) { choice in
                    Task { await controller.choose(id: choice.id) }
                }
                .padding(.horizontal, 14)
                .padding(.vertical, 10)
                .background(EntityTheme.bg.opacity(0.96))
                .overlay(alignment: .top) { Divider().overlay(EntityTheme.hairline) }
            }
        }
        .background(EntityTheme.bg)
    }

    private var putAwayCount: Int {
        scene.things.filter { ($0.z ?? 0) <= TouchKernel.farZ }.count
    }

    private var sceneHeaderBar: some View {
        HStack(alignment: .center, spacing: 10) {
            if controller.isThinking {
                Circle()
                    .fill(EntityTheme.cyan)
                    .frame(width: 7, height: 7)
                    .shadow(color: EntityTheme.cyan, radius: 6)
            }
            VStack(alignment: .leading, spacing: 2) {
                if let caption = scene.caption, !caption.isEmpty {
                    Text(caption)
                        .font(.system(size: 14, weight: .semibold))
                        .foregroundStyle(EntityTheme.ink)
                        .lineLimit(2)
                }
                if controller.isThinking {
                    Text("Thinking…")
                        .font(.system(size: 10.5, weight: .bold, design: .monospaced))
                        .foregroundStyle(EntityTheme.cyan)
                } else if let status = scene.status, !status.isEmpty {
                    Text(status)
                        .font(.system(size: 10.5, weight: .medium, design: .monospaced))
                        .foregroundStyle(status.lowercased().contains("needs") ? EntityTheme.amber : EntityTheme.cyan)
                }
            }
            Spacer()
            if putAwayCount > 0 {
                Text("\(putAwayCount) far")
                    .font(.system(size: 10, weight: .medium, design: .monospaced))
                    .foregroundStyle(EntityTheme.inkMuted)
                    .padding(.horizontal, 8)
                    .padding(.vertical, 4)
                    .background(Capsule().fill(EntityTheme.elevated))
            }
            if controller.undoStack.canUndo {
                Button {
                    if controller.undoLastGesture() {
                        lastGestureHint = "undo"
                    }
                } label: {
                    Label("Undo", systemImage: "arrow.uturn.backward")
                        .font(.system(size: 11, weight: .semibold, design: .monospaced))
                        .foregroundStyle(EntityTheme.ink)
                        .padding(.horizontal, 9)
                        .padding(.vertical, 5)
                        .background(RoundedRectangle(cornerRadius: 7).fill(EntityTheme.elevated).overlay(RoundedRectangle(cornerRadius: 7).stroke(EntityTheme.hairline, lineWidth: 1)))
                }
                .buttonStyle(.plain)
                .accessibilityIdentifier("scene-undo-button")
            }
        }
        .padding(.horizontal, 14)
        .padding(.vertical, 8)
        .background(EntityTheme.surface.opacity(0.75))
        .overlay(alignment: .bottom) { Divider().overlay(EntityTheme.hairline.opacity(0.6)) }
    }

    // MARK: - Living Presence Surface (Default Blank Canvas)

    private var activeSpotlightSessions: [Session] {
        let store = controller.sessions
        let all = store.allSessions.filter { $0.parent == nil && !$0.isHeadless }
        let priority = all.filter {
            let failed = store.handoffsByKey[$0.key]?.isFailed == true
            return $0.status == .running || $0.status == .waiting || $0.status == .limited || failed
        }
        return Array((priority.isEmpty ? all : priority).prefix(4))
    }

    private var headlineCaption: String? {
        if let cap = scene.caption, !cap.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
            return cap
        }
        if let spoken = controller.lastSpokenReply, !spoken.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
            return spoken
        }
        return nil
    }

    private var livingPresenceSurface: some View {
        VStack(spacing: 22) {
            Spacer(minLength: 16)

            PresenceCoreView(
                accent: primaryAccent,
                isThinking: controller.isThinking,
                isVoiceActive: isVoiceActive,
                voice: controller.voice,
                isConnected: controller.connectionState.isConnected
            )
            .frame(width: 156, height: 156)

            VStack(spacing: 10) {
                if controller.isThinking {
                    HStack(spacing: 6) {
                        Circle()
                            .fill(EntityTheme.cyan)
                            .frame(width: 6, height: 6)
                        Text("THINKING")
                            .font(.system(size: 10.5, weight: .bold, design: .monospaced))
                            .tracking(1.6)
                            .foregroundStyle(EntityTheme.cyan)
                    }
                    .padding(.horizontal, 11)
                    .padding(.vertical, 4.5)
                    .background(
                        Capsule()
                            .fill(EntityTheme.cyan.opacity(0.12))
                            .overlay(Capsule().stroke(EntityTheme.cyan.opacity(0.35), lineWidth: 1))
                    )
                }

                if let caption = headlineCaption {
                    Text(caption)
                        .font(.system(size: 16, weight: .medium))
                        .foregroundStyle(EntityTheme.ink)
                        .multilineTextAlignment(.center)
                        .lineSpacing(3)
                        .lineLimit(4)
                        .frame(maxWidth: 440)
                        .padding(.horizontal, 24)
                } else {
                    Text(controller.connectionState.isConnected ? "Ready" : "Connect to entity core")
                        .font(.system(size: 12, weight: .medium, design: .monospaced))
                        .tracking(1.2)
                        .foregroundStyle(EntityTheme.inkMuted)
                }

                if let err = controller.lastMindError {
                    Text(err)
                        .font(.system(size: 11, design: .monospaced))
                        .foregroundStyle(EntityTheme.crimson)
                        .lineLimit(2)
                        .multilineTextAlignment(.center)
                        .padding(.horizontal, 12)
                        .padding(.vertical, 6)
                        .background(
                            RoundedRectangle(cornerRadius: 8)
                                .fill(EntityTheme.crimson.opacity(0.10))
                                .overlay(RoundedRectangle(cornerRadius: 8).stroke(EntityTheme.crimson.opacity(0.35), lineWidth: 1))
                        )
                        .padding(.horizontal, 24)
                }
            }

            // High-throughput glanceable live work chips (1 tap jumps into session transcript)
            if !activeSpotlightSessions.isEmpty {
                VStack(spacing: 7) {
                    ForEach(activeSpotlightSessions) { s in
                        let failed = controller.sessions.handoffsByKey[s.key]?.isFailed == true
                        let needsAttention = s.status == .waiting || s.status == .limited || failed
                        Button {
                            controller.openSession(s)
                        } label: {
                            HStack(spacing: 8) {
                                Text(EntityTheme.glyph(for: s.status, failed: failed))
                                    .font(.system(size: 10, weight: .bold, design: .monospaced))
                                    .foregroundStyle(EntityTheme.color(for: s.status, failed: failed))
                                Text(s.engine)
                                    .font(.system(size: 10, weight: .bold, design: .monospaced))
                                    .foregroundStyle(EntityTheme.engineColor(s.engine))
                                Text(s.displayTitle)
                                    .font(.system(size: 12, weight: .medium))
                                    .foregroundStyle(EntityTheme.ink.opacity(0.9))
                                    .lineLimit(1)
                                Spacer(minLength: 4)
                                Text(EntityTheme.relativeAge(from: s.last))
                                    .font(.system(size: 10, design: .monospaced))
                                    .foregroundStyle(EntityTheme.inkDim)
                            }
                            .padding(.horizontal, 12)
                            .padding(.vertical, 8)
                            .frame(maxWidth: 420)
                            .background(
                                RoundedRectangle(cornerRadius: 10, style: .continuous)
                                    .fill(EntityTheme.surface.opacity(0.72))
                                    .overlay(
                                        RoundedRectangle(cornerRadius: 10, style: .continuous)
                                            .stroke(
                                                s.status == .running ? EntityTheme.cyan.opacity(0.35) :
                                                    (needsAttention ? EntityTheme.amber.opacity(0.45) : EntityTheme.hairline.opacity(0.65)),
                                                lineWidth: 1
                                            )
                                    )
                            )
                        }
                        .buttonStyle(.plain)
                    }
                }
                .padding(.horizontal, 20)
            } else if !controller.depth.today.isEmpty {
                HStack(spacing: 8) {
                    ForEach(controller.depth.today.prefix(4)) { t in
                        Text(t.label)
                            .font(.system(size: 10.5, design: .monospaced))
                            .foregroundStyle(EntityTheme.inkMuted)
                            .padding(.horizontal, 9)
                            .padding(.vertical, 4.5)
                            .background(Capsule().fill(EntityTheme.surface.opacity(0.8)).overlay(Capsule().stroke(EntityTheme.hairline.opacity(0.7), lineWidth: 1)))
                    }
                }
            }

            Spacer(minLength: 24)
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
    }

    // MARK: - Spatial Layout & Edges

    private var orderedThings: [SceneThing] {
        scene.things.sorted { a, b in
            let za = (a.z ?? 0) + (a.on != nil ? 0.5 : 0) + (scene.focus == a.id ? 5 : 0)
            let zb = (b.z ?? 0) + (b.on != nil ? 0.5 : 0) + (scene.focus == b.id ? 5 : 0)
            return za < zb
        }
    }

    private func zOrder(for thing: SceneThing, isFocused: Bool) -> Double {
        if activeDragId == thing.id { return 100 }
        if isFocused { return 50 }
        return (thing.z ?? 0) + (thing.on != nil ? 5 : 0)
    }

    private func applyGesture(_ input: GestureInput, label: String) {
        if controller.performGesture(input) != nil {
            lastGestureHint = label
        }
    }

    private func computePositions(in size: CGSize) -> [String: CGPoint] {
        var map: [String: CGPoint] = [:]
        let w = max(240, size.width)
        let h = max(240, size.height)
        let unplaced = scene.things.filter { $0.at == nil && $0.on == nil }

        if w < 560 {
            let count = max(1, unplaced.count)
            let topPad: CGFloat = 76
            let bottomPad: CGFloat = 72
            let spanH = max(120, h - topPad - bottomPad)
            for (idx, thing) in unplaced.enumerated() {
                let y = count == 1 ? h * 0.48 : topPad + spanH * CGFloat(idx) / CGFloat(count - 1)
                let xFrac: CGFloat = (idx % 2 == 0) ? 0.42 : 0.58
                map[thing.id] = CGPoint(x: w * xFrac, y: y)
            }
        } else {
            let cols = max(1, min(unplaced.count, w > 900 ? 3 : 2))
            let rows = max(1, Int(ceil(Double(unplaced.count) / Double(cols))))
            let padX: CGFloat = min(140, w * 0.18)
            let padY: CGFloat = min(120, h * 0.22)
            for (idx, thing) in unplaced.enumerated() {
                let row = idx / cols
                let col = idx % cols
                let itemsInRow = (row == rows - 1) ? (unplaced.count - row * cols) : cols
                let x: CGFloat = itemsInRow == 1
                    ? w / 2
                    : padX + (w - 2 * padX) * CGFloat(col) / CGFloat(itemsInRow - 1)
                let y: CGFloat = rows == 1
                    ? h / 2
                    : padY + (h - 2 * padY) * CGFloat(row) / CGFloat(rows - 1)
                map[thing.id] = CGPoint(x: x, y: y)
            }
        }

        for thing in scene.things {
            if let at = thing.at, at.count == 2 {
                map[thing.id] = CGPoint(
                    x: min(w - 28, max(28, w * at[0])),
                    y: min(h - 28, max(28, h * at[1]))
                )
            }
        }

        for thing in scene.things where thing.on != nil {
            if let base = TouchKernel.base(of: thing.id, in: scene), let basePos = map[base.id] {
                let pile = TouchKernel.pile(on: base.id, in: scene)
                let depth = (pile.firstIndex(where: { $0.id == thing.id }) ?? 0) + 1
                map[thing.id] = CGPoint(x: basePos.x + CGFloat(depth) * 12, y: basePos.y + CGFloat(depth) * 14)
            }
        }
        return map
    }

    private func hitTestThing(at point: CGPoint, excluding: String, positions: [String: CGPoint]) -> String? {
        for thing in scene.things where thing.id != excluding {
            guard let pos = positions[thing.id] else { continue }
            if hypot(point.x - pos.x, point.y - pos.y) < 72 {
                return thing.id
            }
        }
        return nil
    }

    private func drawEdges(in ctx: inout GraphicsContext, positions: [String: CGPoint]) {
        for edge in scene.edges {
            guard let a = positions[edge.from], let b = positions[edge.to] else { continue }
            var path = Path()
            path.move(to: a)
            let mid = CGPoint(x: (a.x + b.x) / 2, y: (a.y + b.y) / 2 - 14)
            path.addQuadCurve(to: b, control: mid)

            let toState = scene.thing(id: edge.to)?.state ?? .idle
            let strokeColor: Color = switch toState {
            case .working: EntityTheme.cyan.opacity(0.75)
            case .needs: EntityTheme.amber.opacity(0.75)
            case .done: EntityTheme.emerald.opacity(0.45)
            case .idle: EntityTheme.hairline.opacity(0.85)
            }
            let style = StrokeStyle(
                lineWidth: toState == .working ? 2.0 : 1.3,
                dash: toState == .idle ? [5, 4] : []
            )
            ctx.stroke(path, with: .color(strokeColor), style: style)
        }
    }
}

/// Deep obsidian radial ambient field with optional ultra-faint industrial drafting ticks.
private struct AmbientPresenceField: View {
    let accent: Color
    let energetic: Bool
    let showDraftingTicks: Bool

    var body: some View {
        ZStack {
            EntityTheme.bg

            RadialGradient(
                colors: [
                    accent.opacity(energetic ? 0.14 : 0.06),
                    accent.opacity(energetic ? 0.04 : 0.015),
                    Color.clear
                ],
                center: UnitPoint(x: 0.5, y: 0.36),
                startRadius: 12,
                endRadius: 340
            )
            .animation(.easeInOut(duration: 0.45), value: energetic)

            if showDraftingTicks {
                Canvas { ctx, size in
                    let step: CGFloat = 40
                    var path = Path()
                    var x: CGFloat = step
                    while x < size.width {
                        var y: CGFloat = step
                        while y < size.height {
                            path.move(to: CGPoint(x: x - 2.5, y: y))
                            path.addLine(to: CGPoint(x: x + 2.5, y: y))
                            path.move(to: CGPoint(x: x, y: y - 2.5))
                            path.addLine(to: CGPoint(x: x, y: y + 2.5))
                            y += step
                        }
                        x += step
                    }
                    ctx.stroke(path, with: .color(EntityTheme.hairline.opacity(0.28)), lineWidth: 0.6)
                }
            }
        }
        .allowsHitTesting(false)
    }
}

/// Living industrial-personal Presence Core: calm harmonic breath at rest, instant orbital pulse when thinking or speaking.
private struct PresenceCoreView: View {
    let accent: Color
    let isThinking: Bool
    let isVoiceActive: Bool
    let voice: VoiceController
    let isConnected: Bool

    var body: some View {
        let audioLevel = CGFloat(voice.audioLevel)
        TimelineView(.animation(minimumInterval: 1.0 / 30.0)) { timeline in
            let t = timeline.date.timeIntervalSinceReferenceDate
            let breathSpeed = isThinking ? 3.2 : (isVoiceActive ? 2.4 : 0.75)
            let wave = (sin(t * breathSpeed) + 1.0) * 0.5 // 0...1
            let voiceBoost = isVoiceActive ? min(18.0, audioLevel * 36.0) : 0.0

            Canvas { ctx, size in
                let center = CGPoint(x: size.width / 2, y: size.height / 2)

                // Outer precision instrument ring + 4 cardinal ticks
                let outerR: CGFloat = 58 + CGFloat(wave) * (isThinking ? 6 : 2.5) + voiceBoost * 0.35
                let outerRect = CGRect(x: center.x - outerR, y: center.y - outerR, width: outerR * 2, height: outerR * 2)
                ctx.stroke(Path(ellipseIn: outerRect), with: .color(accent.opacity(isThinking ? 0.28 : 0.14)), lineWidth: 1)

                var ticks = Path()
                for deg in [0.0, 90.0, 180.0, 270.0] {
                    let rad = deg * .pi / 180.0
                    let r1 = outerR + 3
                    let r2 = outerR + 8
                    ticks.move(to: CGPoint(x: center.x + cos(rad) * r1, y: center.y + sin(rad) * r1))
                    ticks.addLine(to: CGPoint(x: center.x + cos(rad) * r2, y: center.y + sin(rad) * r2))
                }
                ctx.stroke(ticks, with: .color(EntityTheme.hairline.opacity(isThinking ? 0.85 : 0.45)), lineWidth: 1)

                // Harmonic mid ring
                let midR: CGFloat = 34 + CGFloat(wave) * (isThinking ? 10 : 4) + voiceBoost * 0.6
                let midRect = CGRect(x: center.x - midR, y: center.y - midR, width: midR * 2, height: midR * 2)
                ctx.stroke(Path(ellipseIn: midRect), with: .color(accent.opacity(isThinking ? 0.55 : 0.24)), lineWidth: isThinking ? 1.5 : 1)

                // Fast orbiting telemetry arc while thinking
                if isThinking {
                    let startAngle = Angle.radians(t * 2.6)
                    let endAngle = Angle.radians(t * 2.6 + 1.35)
                    var arc = Path()
                    arc.addArc(center: center, radius: outerR, startAngle: startAngle, endAngle: endAngle, clockwise: false)
                    ctx.stroke(arc, with: .color(accent.opacity(0.95)), style: StrokeStyle(lineWidth: 2.2, lineCap: .round))

                    var arc2 = Path()
                    arc2.addArc(center: center, radius: midR, startAngle: Angle.radians(-t * 1.9), endAngle: Angle.radians(-t * 1.9 + 0.9), clockwise: false)
                    ctx.stroke(arc2, with: .color(accent.opacity(0.7)), style: StrokeStyle(lineWidth: 1.4, lineCap: .round))
                }

                // Soft inner aura
                let auraR: CGFloat = 20 + CGFloat(wave) * 7 + voiceBoost * 0.4
                let auraRect = CGRect(x: center.x - auraR, y: center.y - auraR, width: auraR * 2, height: auraR * 2)
                ctx.fill(Path(ellipseIn: auraRect), with: .color(accent.opacity(isThinking ? 0.22 : 0.11)))

                // Luminous center singularity
                let coreR: CGFloat = (isThinking ? 6.5 : 5.2) + CGFloat(wave) * 1.5
                let coreRect = CGRect(x: center.x - coreR, y: center.y - coreR, width: coreR * 2, height: coreR * 2)
                ctx.fill(Path(ellipseIn: coreRect), with: .color(isConnected ? accent : EntityTheme.inkDim))
            }
        }
        .shadow(color: accent.opacity(isThinking ? 0.55 : 0.28), radius: isThinking ? 18 : 10)
    }
}
