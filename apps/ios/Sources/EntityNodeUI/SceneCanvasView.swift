import EntityNodeKit
import SwiftUI

/// Full-bleed spatial Scene + Living Presence canvas (zero chrome bloat, 120fps drag, direct touch inside `view` frames).
public struct SceneCanvasView: View {
    @Bindable public var controller: NodeController

    @State private var activeDragId: String? = nil
    @State private var activeDragOffset: CGSize = .zero

    public init(controller: NodeController) {
        self.controller = controller
    }

    private var scene: EntityNodeKit.Scene { controller.scene }

    private var hasNeeds: Bool {
        scene.things.contains { $0.state == .needs }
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
        ZStack {
            AmbientPresenceField(
                accent: primaryAccent,
                energetic: controller.isThinking || isVoiceActive
            )

            GeometryReader { geo in
                let size = geo.size
                let positions = computePositions(in: size)

                ZStack {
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

                        // Things in true form
                        ForEach(orderedThings) { thing in
                            let basePos = positions[thing.id] ?? CGPoint(x: size.width / 2, y: size.height / 2)
                            let isDragging = activeDragId == thing.id
                            let dragDelta = isDragging ? activeDragOffset : .zero
                            let stackCount = TouchKernel.pile(on: thing.id, in: scene).count
                            let isFocused = scene.focus == thing.id
                            let isDimmed = scene.focus != nil && !isFocused
                            let isInteractiveView = thing.kind.lowercased() == "view"

                            let dragGesture = DragGesture(minimumDistance: 6)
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
                                    _ = controller.performGesture(input)
                                }

                            ThingFormView(
                                thing: thing,
                                isFocused: isFocused,
                                isDimmed: isDimmed,
                                stackCount: stackCount,
                                fetchBlob: { [controller] hash, thumb in
                                    await controller.fetchBlob(hash: hash, thumb: thumb)
                                },
                                onHeaderTap: isInteractiveView ? {
                                    if activeDragId == nil {
                                        _ = controller.performGesture(GestureInput(gesture: .tap, id: thing.id))
                                    }
                                } : nil,
                                headerDragGesture: isInteractiveView ? AnyGesture(dragGesture.map { _ in () }) : nil
                            )
                            .position(basePos)
                            .offset(dragDelta)
                            .transaction { txn in
                                if isDragging { txn.animation = nil }
                            }
                            .zIndex(zOrder(for: thing, isFocused: isFocused))
                            .modifier(
                                CardGestureModifier(
                                    enabled: !isInteractiveView,
                                    dragGesture: dragGesture,
                                    onTap: {
                                        if activeDragId == nil {
                                            _ = controller.performGesture(GestureInput(gesture: .tap, id: thing.id))
                                        }
                                    },
                                    onHold: {
                                        if activeDragId == nil {
                                            _ = controller.performGesture(GestureInput(gesture: .hold, id: thing.id))
                                        }
                                    },
                                    onPinchSpread: { mag in
                                        if mag > 1.18 {
                                            let g: HandGesture = stackCount > 0 ? .pullApart : .spread
                                            _ = controller.performGesture(GestureInput(gesture: g, id: thing.id, x: Double(basePos.x / max(1, size.width)), y: Double(basePos.y / max(1, size.height))))
                                        } else if mag < 0.85 {
                                            _ = controller.performGesture(GestureInput(gesture: .pinch, id: thing.id))
                                        }
                                    }
                                )
                            )
                        }
                    }
                }
                .contentShape(Rectangle())
            }

            // Floating whisper-clean caption at top center when things are on screen
            if !scene.things.isEmpty {
                VStack {
                    floatingSceneCaption
                        .padding(.top, 10)
                        .padding(.horizontal, 58)
                    Spacer()
                }
                .allowsHitTesting(controller.undoStack.canUndo)
            }

            // Outward action ✓ gate bar (sits cleanly above the floating voice dock)
            if !scene.choices.isEmpty {
                VStack {
                    Spacer()
                    OutwardGateBar(choices: scene.choices) { choice in
                        Task { await controller.choose(id: choice.id) }
                    }
                    .padding(.horizontal, 16)
                    .padding(.bottom, 74)
                }
            }
        }
    }

    private var floatingSceneCaption: some View {
        HStack(spacing: 8) {
            if controller.isThinking {
                Circle()
                    .fill(EntityTheme.cyan)
                    .frame(width: 6, height: 6)
                    .shadow(color: EntityTheme.cyan, radius: 5)
            }
            if let caption = scene.caption, !caption.isEmpty {
                Text(caption)
                    .font(.system(size: 13.5, weight: .medium))
                    .foregroundStyle(EntityTheme.ink.opacity(0.92))
                    .lineLimit(1)
            } else if controller.isThinking {
                Text("Thinking")
                    .font(.system(size: 11.5, weight: .medium, design: .monospaced))
                    .foregroundStyle(EntityTheme.cyan)
            }
            if controller.undoStack.canUndo {
                Button {
                    _ = controller.undoLastGesture()
                } label: {
                    Image(systemName: "arrow.uturn.backward")
                        .font(.system(size: 11, weight: .semibold))
                        .foregroundStyle(EntityTheme.inkMuted)
                        .padding(5)
                        .background(Circle().fill(EntityTheme.surface.opacity(0.85)))
                }
                .buttonStyle(.plain)
                .accessibilityIdentifier("scene-undo-button")
            }
        }
        .padding(.horizontal, 12)
        .padding(.vertical, 6)
        .background(
            Capsule()
                .fill(EntityTheme.surface.opacity(0.68))
                .overlay(Capsule().stroke(EntityTheme.hairline.opacity(0.45), lineWidth: 0.75))
        )
    }

    // MARK: - Pure Living Presence Surface (Zero Bloat)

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
        VStack(spacing: 24) {
            Spacer()

            PresenceCoreView(
                accent: primaryAccent,
                isThinking: controller.isThinking,
                isVoiceActive: isVoiceActive,
                voice: controller.voice,
                isConnected: controller.connectionState.isConnected
            )
            .frame(width: 156, height: 156)

            VStack(spacing: 10) {
                if let caption = headlineCaption {
                    Text(caption)
                        .font(.system(size: 16, weight: .medium))
                        .foregroundStyle(EntityTheme.ink.opacity(0.94))
                        .multilineTextAlignment(.center)
                        .lineSpacing(3)
                        .lineLimit(3)
                        .frame(maxWidth: 420)
                        .padding(.horizontal, 28)
                } else if !controller.connectionState.isConnected {
                    Text("Offline")
                        .font(.system(size: 11.5, weight: .medium, design: .monospaced))
                        .foregroundStyle(EntityTheme.inkMuted)
                }

                if let err = controller.lastMindError {
                    Text(err)
                        .font(.system(size: 10.5, design: .monospaced))
                        .foregroundStyle(EntityTheme.crimson)
                        .lineLimit(2)
                        .multilineTextAlignment(.center)
                        .padding(.horizontal, 24)
                }
            }

            Spacer()
            Spacer().frame(height: 54)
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

    private func computePositions(in size: CGSize) -> [String: CGPoint] {
        var map: [String: CGPoint] = [:]
        let w = max(240, size.width)
        let h = max(240, size.height)
        let unplaced = scene.things.filter { $0.at == nil && $0.on == nil }

        if w < 560 {
            let count = max(1, unplaced.count)
            let topPad: CGFloat = 94
            let bottomPad: CGFloat = 110
            let spanH = max(120, h - topPad - bottomPad)
            for (idx, thing) in unplaced.enumerated() {
                let y = count == 1 ? h * 0.46 : topPad + spanH * CGFloat(idx) / CGFloat(count - 1)
                let xFrac: CGFloat = count == 1 ? 0.5 : ((idx % 2 == 0) ? 0.42 : 0.58)
                map[thing.id] = CGPoint(x: w * xFrac, y: y)
            }
        } else {
            let cols = max(1, min(unplaced.count, w > 900 ? 3 : 2))
            let rows = max(1, Int(ceil(Double(unplaced.count) / Double(cols))))
            let padX: CGFloat = min(160, w * 0.20)
            let padY: CGFloat = min(130, h * 0.22)
            for (idx, thing) in unplaced.enumerated() {
                let row = idx / cols
                let col = idx % cols
                let itemsInRow = (row == rows - 1) ? (unplaced.count - row * cols) : cols
                let x: CGFloat = itemsInRow == 1
                    ? w / 2
                    : padX + (w - 2 * padX) * CGFloat(col) / CGFloat(itemsInRow - 1)
                let y: CGFloat = rows == 1
                    ? h * 0.47
                    : padY + (h - 2 * padY - 36) * CGFloat(row) / CGFloat(rows - 1)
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
            case .working: EntityTheme.cyan.opacity(0.65)
            case .needs: EntityTheme.amber.opacity(0.65)
            case .done: EntityTheme.emerald.opacity(0.40)
            case .idle: EntityTheme.hairline.opacity(0.75)
            }
            let style = StrokeStyle(
                lineWidth: toState == .working ? 1.8 : 1.1,
                dash: toState == .idle ? [4, 4] : []
            )
            ctx.stroke(path, with: .color(strokeColor), style: style)
        }
    }
}

private struct CardGestureModifier<DG: Gesture>: ViewModifier {
    let enabled: Bool
    let dragGesture: DG
    let onTap: () -> Void
    let onHold: () -> Void
    let onPinchSpread: (CGFloat) -> Void

    @ViewBuilder
    func body(content: Content) -> some View {
        if enabled {
            content
                .gesture(dragGesture)
                .simultaneousGesture(TapGesture().onEnded(onTap))
                .simultaneousGesture(LongPressGesture(minimumDuration: 0.45).onEnded { _ in onHold() })
                .simultaneousGesture(MagnifyGesture().onEnded { v in onPinchSpread(v.magnification) })
        } else {
            content
        }
    }
}

/// Pure obsidian ambient field — zero grid lines or chrome clutter.
private struct AmbientPresenceField: View {
    let accent: Color
    let energetic: Bool

    var body: some View {
        ZStack {
            EntityTheme.bg
            RadialGradient(
                colors: [
                    accent.opacity(energetic ? 0.13 : 0.05),
                    accent.opacity(energetic ? 0.035 : 0.012),
                    Color.clear
                ],
                center: UnitPoint(x: 0.5, y: 0.42),
                startRadius: 10,
                endRadius: 340
            )
            .animation(.easeInOut(duration: 0.4), value: energetic)
        }
        .ignoresSafeArea()
        .allowsHitTesting(false)
    }
}

/// Living Presence Core: calm harmonic breath at rest, instant orbital pulse when thinking or speaking.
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
            let breathSpeed = isThinking ? 3.2 : (isVoiceActive ? 2.4 : 0.72)
            let wave = (sin(t * breathSpeed) + 1.0) * 0.5
            let voiceBoost = isVoiceActive ? min(18.0, audioLevel * 36.0) : 0.0

            Canvas { ctx, size in
                let center = CGPoint(x: size.width / 2, y: size.height / 2)

                let outerR: CGFloat = 56 + CGFloat(wave) * (isThinking ? 6 : 2.5) + voiceBoost * 0.35
                let outerRect = CGRect(x: center.x - outerR, y: center.y - outerR, width: outerR * 2, height: outerR * 2)
                ctx.stroke(Path(ellipseIn: outerRect), with: .color(accent.opacity(isThinking ? 0.28 : 0.12)), lineWidth: 0.9)

                let midR: CGFloat = 32 + CGFloat(wave) * (isThinking ? 10 : 4) + voiceBoost * 0.6
                let midRect = CGRect(x: center.x - midR, y: center.y - midR, width: midR * 2, height: midR * 2)
                ctx.stroke(Path(ellipseIn: midRect), with: .color(accent.opacity(isThinking ? 0.55 : 0.22)), lineWidth: isThinking ? 1.4 : 0.9)

                if isThinking {
                    var arc = Path()
                    arc.addArc(center: center, radius: outerR, startAngle: .radians(t * 2.8), endAngle: .radians(t * 2.8 + 1.4), clockwise: false)
                    ctx.stroke(arc, with: .color(accent.opacity(0.95)), style: StrokeStyle(lineWidth: 2.0, lineCap: .round))

                    var arc2 = Path()
                    arc2.addArc(center: center, radius: midR, startAngle: .radians(-t * 2.0), endAngle: .radians(-t * 2.0 + 0.95), clockwise: false)
                    ctx.stroke(arc2, with: .color(accent.opacity(0.65)), style: StrokeStyle(lineWidth: 1.3, lineCap: .round))
                }

                let auraR: CGFloat = 18 + CGFloat(wave) * 7 + voiceBoost * 0.4
                let auraRect = CGRect(x: center.x - auraR, y: center.y - auraR, width: auraR * 2, height: auraR * 2)
                ctx.fill(Path(ellipseIn: auraRect), with: .color(accent.opacity(isThinking ? 0.22 : 0.10)))

                let coreR: CGFloat = (isThinking ? 6.2 : 4.8) + CGFloat(wave) * 1.4
                let coreRect = CGRect(x: center.x - coreR, y: center.y - coreR, width: coreR * 2, height: coreR * 2)
                ctx.fill(Path(ellipseIn: coreRect), with: .color(isConnected ? accent : EntityTheme.inkDim))
            }
        }
        .shadow(color: accent.opacity(isThinking ? 0.5 : 0.25), radius: isThinking ? 18 : 10)
    }
}
