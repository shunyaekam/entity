import EntityNodeKit
import SwiftUI

/// Interactive spatial Scene canvas implementing the fixed deterministic gesture grammar (`docs/interaction.md`):
/// - Tap: peek (`open`)
/// - Hold (≥ 450 ms): focus (`focus` toggle; unfocused things recede)
/// - Drag / Throw: place (`at` fractions); drop slowly onto another thing → stack (`on`); drag stacked off → pull-apart
/// - Flick-away: put away (`z = -3`, edge `at`, never deleted)
/// - Two-finger Pinch / Spread (`MagnifyGesture`): nearer/farther (`z ± 1`) or fan out a stack
/// - Undo: exact inverse patch
/// - Outward choices: routed through `OutwardGateBar` (✓ gate)
public struct SceneCanvasView: View {
    @Bindable public var controller: NodeController

    @State private var activeDragId: String? = nil
    @State private var activeDragOffset: CGSize = .zero
    @State private var lastGestureHint: String? = nil

    public init(controller: NodeController) {
        self.controller = controller
    }

    private var scene: EntityNodeKit.Scene { controller.scene }

    public var body: some View {
        VStack(spacing: 0) {
            // Scene caption & status header
            if scene.caption != nil || scene.status != nil || !controller.undoStack.steps.isEmpty || putAwayCount > 0 {
                sceneHeaderBar
            }

            // Spatial canvas
            GeometryReader { geo in
                let size = geo.size
                let positions = computePositions(in: size)

                ZStack {
                    // Subtle precision telemetry grid
                    TelemetryGridBackground()

                    if scene.things.isEmpty {
                        emptyBreathingField
                    } else {
                        // Directed flow edges
                        Canvas { ctx, _ in
                            drawEdges(in: &ctx, positions: positions)
                        }
                        .allowsHitTesting(false)

                        // Things in true form, with TouchKernel gesture bindings
                        ForEach(orderedThings) { thing in
                            let basePos = positions[thing.id] ?? CGPoint(x: size.width / 2, y: size.height / 2)
                            let dragDelta = activeDragId == thing.id ? activeDragOffset : .zero
                            let livePos = CGPoint(x: basePos.x + dragDelta.width, y: basePos.y + dragDelta.height)
                            let stackCount = TouchKernel.pile(on: thing.id, in: scene).count
                            let isFocused = scene.focus == thing.id
                            let isDimmed = scene.focus != nil && !isFocused

                            ThingFormView(
                                thing: thing,
                                isFocused: isFocused,
                                isDimmed: isDimmed,
                                stackCount: stackCount
                            )
                            .position(livePos)
                            .zIndex(zOrder(for: thing, isFocused: isFocused))
                            .highPriorityGesture(
                                TapGesture().onEnded {
                                    applyGesture(GestureInput(gesture: .tap, id: thing.id), label: "tap \(thing.label)")
                                }
                            )
                            .simultaneousGesture(
                                LongPressGesture(minimumDuration: 0.45).onEnded { _ in
                                    applyGesture(GestureInput(gesture: .hold, id: thing.id), label: "focus \(thing.label)")
                                }
                            )
                            .simultaneousGesture(
                                DragGesture(minimumDistance: 8)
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

                    // Bottom-left gesture telemetry pill
                    if let hint = lastGestureHint {
                        VStack {
                            Spacer()
                            HStack {
                                Text("[hand] \(hint)")
                                    .font(.system(size: 10.5, weight: .medium, design: .monospaced))
                                    .foregroundStyle(EntityTheme.cyan)
                                    .padding(.horizontal, 9)
                                    .padding(.vertical, 4)
                                    .background(Capsule().fill(EntityTheme.surface.opacity(0.92)).overlay(Capsule().stroke(EntityTheme.hairline, lineWidth: 1)))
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
            VStack(alignment: .leading, spacing: 2) {
                if let caption = scene.caption, !caption.isEmpty {
                    Text(caption)
                        .font(.system(size: 14, weight: .semibold))
                        .foregroundStyle(EntityTheme.ink)
                        .lineLimit(2)
                }
                if let status = scene.status, !status.isEmpty {
                    Text(status)
                        .font(.system(size: 11, weight: .medium, design: .monospaced))
                        .foregroundStyle(status.lowercased().contains("needs") ? EntityTheme.amber : EntityTheme.cyan)
                }
            }
            Spacer()
            if putAwayCount > 0 {
                Text("\(putAwayCount) far")
                    .font(.system(size: 10.5, weight: .medium, design: .monospaced))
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
                        .font(.system(size: 11.5, weight: .semibold, design: .monospaced))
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
        .padding(.vertical, 9)
        .background(EntityTheme.surface.opacity(0.85))
        .overlay(alignment: .bottom) { Divider().overlay(EntityTheme.hairline) }
    }

    private var emptyBreathingField: some View {
        VStack(spacing: 12) {
            ZStack {
                Circle()
                    .stroke(EntityTheme.cyan.opacity(0.25), lineWidth: 1)
                    .frame(width: 58, height: 58)
                Circle()
                    .fill(EntityTheme.cyan)
                    .frame(width: 10, height: 10)
                    .shadow(color: EntityTheme.cyan.opacity(0.8), radius: 10)
            }
            Text(controller.connectionState.isConnected ? "Ready · speak or point" : "Connect to entity core")
                .font(.system(size: 12.5, weight: .medium, design: .monospaced))
                .foregroundStyle(EntityTheme.inkMuted)
            if !controller.depth.today.isEmpty {
                HStack(spacing: 8) {
                    ForEach(controller.depth.today.prefix(4)) { t in
                        Text(t.label)
                            .font(.system(size: 10.5, design: .monospaced))
                            .foregroundStyle(EntityTheme.inkDim)
                            .padding(.horizontal, 8)
                            .padding(.vertical, 4)
                            .background(Capsule().fill(EntityTheme.surface).overlay(Capsule().stroke(EntityTheme.hairline, lineWidth: 1)))
                    }
                }
            }
        }
    }

    private var orderedThings: [SceneThing] {
        // Put-away items at the back, stacked children above their base, focused on top.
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

    /// Deterministic physical layout: honours `thing.at` fractions when placed by hand,
    /// offsets stacked items onto their base, and lays out untouched DAG nodes without overlap.
    private func computePositions(in size: CGSize) -> [String: CGPoint] {
        var map: [String: CGPoint] = [:]
        let w = max(240, size.width)
        let h = max(240, size.height)
        let unplaced = scene.things.filter { $0.at == nil && $0.on == nil }

        if w < 560 {
            // Compact portrait (iPhone): clean staggered vertical flow so open cards never overlap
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
            // Wide / iPad workbench: generous horizontal spread so open cards & edges breathe cleanly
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

        // Explicit hand positions (`at: [fx, fy]`)
        for thing in scene.things {
            if let at = thing.at, at.count == 2 {
                map[thing.id] = CGPoint(
                    x: min(w - 28, max(28, w * at[0])),
                    y: min(h - 28, max(28, h * at[1]))
                )
            }
        }

        // Stacked items rest directly on their base with a crisp physical cascade offset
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

private struct TelemetryGridBackground: View {
    var body: some View {
        Canvas { ctx, size in
            let step: CGFloat = 32
            var path = Path()
            var x: CGFloat = 0
            while x <= size.width {
                path.move(to: CGPoint(x: x, y: 0))
                path.addLine(to: CGPoint(x: x, y: size.height))
                x += step
            }
            var y: CGFloat = 0
            while y <= size.height {
                path.move(to: CGPoint(x: 0, y: y))
                path.addLine(to: CGPoint(x: size.width, y: y))
                y += step
            }
            ctx.stroke(path, with: .color(EntityTheme.hairline.opacity(0.22)), lineWidth: 0.5)
        }
        .allowsHitTesting(false)
    }
}
