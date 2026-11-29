import Foundation

/// Exact Swift port of the deterministic hand interaction kernel (`apps/shell/src/touch.js`, `docs/interaction.md`).
/// Zero model on the interaction path: every gesture maps to ONE reversible hand patch in the same frame,
/// touching only `open`, `at`, `z`, `on`, and `focus` of things already on screen.
/// A gesture can NEVER mutate labels/states/bodies or trigger an outward commitment (those stay behind the ✓ gate).
public enum HandGesture: String, Codable, Equatable, CaseIterable, Sendable {
    case tap
    case hold
    case drag
    case `throw` = "throw"
    case flickAway = "flick-away"
    case stack
    case pullApart = "pull-apart"
    case spread
    case pinch
    case undo

    /// True if this gesture wakes the mind; false if it is quiet (logged + applied, no model call).
    public var wakesMind: Bool {
        switch self {
        case .tap, .hold, .flickAway, .stack: return true
        case .drag, .throw, .pullApart, .spread, .pinch, .undo: return false
        }
    }
}

public struct GestureInput: Equatable, Sendable {
    public var gesture: HandGesture
    public var id: String
    /// Screen fractions `0...1` (optional; required for drag/throw).
    public var x: Double?
    public var y: Double?
    /// Target thing id for `.stack`.
    public var on: String?
    /// Step count for `.spread` / `.pinch`.
    public var steps: Int

    public init(gesture: HandGesture, id: String, x: Double? = nil, y: Double? = nil, on: String? = nil, steps: Int = 1) {
        self.gesture = gesture
        self.id = id
        self.x = x
        self.y = y
        self.on = on
        self.steps = steps
    }
}

public struct HandTransformResult: Equatable, Sendable {
    public var patch: ScenePatch
    public var inverse: ScenePatch
    public var wakesMind: Bool
}

public struct UndoStep: Equatable, Sendable {
    public var gesture: HandGesture
    public var thingId: String
    public var patch: ScenePatch
    public var inverse: ScenePatch
}

public enum TouchKernel {
    public static let farZ: Double = -3
    public static let zMin: Double = -3
    public static let zMax: Double = 2
    /// Friction decay constant for throws (280 ms, matching `touch.js`).
    public static let throwTauSeconds: Double = 0.280
    /// Velocity thresholds in points/second (matching 0.9 px/ms = 900 pt/s and 2.6 px/ms = 2600 pt/s).
    public static let throwVelocityPtPerSec: Double = 900
    public static let flickVelocityPtPerSec: Double = 2600

    private static func clamp(_ v: Double, _ lo: Double, _ hi: Double) -> Double {
        min(hi, max(lo, v))
    }

    private static func round3(_ v: Double) -> Double {
        (v * 1000).rounded() / 1000
    }

    /// All things stacked (directly or transitively) on `id`, bottom first.
    public static func pile(on id: String, in scene: Scene) -> [SceneThing] {
        var out: [SceneThing] = []
        var seen: Set<String> = [id]
        var grew = true
        while grew {
            grew = false
            for t in scene.things {
                if let on = t.on, seen.contains(on), !seen.contains(t.id) {
                    seen.insert(t.id)
                    out.append(t)
                    grew = true
                }
            }
        }
        return out
    }

    /// Bottom-most thing in a stack.
    public static func base(of id: String, in scene: Scene) -> SceneThing? {
        var cur = scene.thing(id: id)
        var guardCount = 0
        while let c = cur, let on = c.on, guardCount < 64 {
            guardCount += 1
            guard let next = scene.thing(id: on) else { break }
            cur = next
        }
        return cur
    }

    /// Exact inverse patch of `patch` applied to `scene` (only for hand fields touched by `patch`).
    public static func inverse(of patch: ScenePatch, on scene: Scene) -> ScenePatch {
        let invFocus: String? = patch.focus != nil ? (scene.focus ?? "") : nil
        let invThings: [ThingPatch] = (patch.things ?? []).map { tp in
            let t = scene.thing(id: tp.id)
            return ThingPatch(
                id: tp.id,
                open: tp.open != nil ? (t?.open ?? false) : nil,
                at: tp.at != nil ? (t?.at ?? []) : nil,
                z: tp.z != nil ? (t?.z ?? 0) : nil,
                on: tp.on != nil ? (t?.on ?? "") : nil
            )
        }
        return ScenePatch(
            caption: nil,
            things: invThings.isEmpty ? nil : invThings,
            focus: invFocus
        )
    }

    /// Pure deterministic transform: `(scene, gesture) -> (patch, inverse, wakesMind)?`.
    public static func transform(scene: Scene, input g: GestureInput) -> HandTransformResult? {
        guard let t = scene.thing(id: g.id) else { return nil }
        let id = t.id
        let z = t.z ?? 0
        let at: [Double]? = if let x = g.x, let y = g.y {
            [round3(clamp(x, -0.1, 1.1)), round3(clamp(y, -0.1, 1.1))]
        } else {
            nil
        }

        let patch: ScenePatch
        switch g.gesture {
        case .tap:
            patch = ScenePatch(things: [ThingPatch(id: id, open: !(t.open ?? false))])

        case .hold:
            patch = ScenePatch(focus: scene.focus == id ? "" : id)

        case .drag, .throw:
            guard let at else { return nil }
            patch = ScenePatch(things: [ThingPatch(id: id, at: at, on: t.on != nil ? "" : nil)])

        case .flickAway:
            patch = ScenePatch(
                things: [ThingPatch(id: id, open: false, at: at, z: farZ, on: t.on != nil ? "" : nil)],
                focus: scene.focus == id ? "" : nil
            )

        case .stack:
            guard let targetId = g.on, let target = scene.thing(id: targetId), target.id != id else { return nil }
            guard let baseThing = base(of: target.id, in: scene), baseThing.id != id else { return nil }
            if pile(on: id, in: scene).contains(where: { $0.id == target.id }) { return nil } // prevent cycles
            patch = ScenePatch(things: [ThingPatch(id: id, open: false, at: [], on: target.id)])

        case .pullApart:
            if t.on != nil {
                patch = ScenePatch(things: [ThingPatch(id: id, at: at, on: "")])
            } else {
                let p = pile(on: id, in: scene)
                guard !p.isEmpty else { return nil }
                let center = at ?? [0.5, 0.5]
                let n = Double(p.count)
                let fanned = p.enumerated().map { idx, item in
                    let ox = (Double(idx) - (n - 1) / 2.0) * 0.13 + 0.07
                    return ThingPatch(
                        id: item.id,
                        at: [round3(clamp(center[0] + ox, 0.06, 0.94)), round3(clamp(center[1] + 0.02, 0.08, 0.92))],
                        on: ""
                    )
                }
                patch = ScenePatch(things: fanned)
            }

        case .spread, .pinch:
            let mag = Double(max(1, abs(g.steps)))
            let delta = g.gesture == .spread ? mag : -mag
            let nextZ = clamp(z + delta, zMin, zMax)
            guard nextZ != z else { return nil }
            patch = ScenePatch(things: [ThingPatch(id: id, z: nextZ)])

        case .undo:
            return nil
        }

        guard patch.isHandPatch(in: scene) else { return nil }
        let inv = inverse(of: patch, on: scene)
        return HandTransformResult(patch: patch, inverse: inv, wakesMind: g.gesture.wakesMind)
    }

    /// Classify a pointer/touch release on a dragged thing into `stack`, `flick-away`, `pull-apart`, `throw`, or `drag`.
    public static func classifyRelease(
        id: String,
        stacked: Bool,
        releasePoint: (x: Double, y: Double),
        velocityPtPerSec: (vx: Double, vy: Double),
        canvasSize: (w: Double, h: Double),
        overThingId: String?
    ) -> GestureInput {
        let w = max(1, canvasSize.w)
        let h = max(1, canvasSize.h)
        let vx = velocityPtPerSec.vx
        let vy = velocityPtPerSec.vy
        let speed = hypot(vx, vy)
        let lx = releasePoint.x + vx * throwTauSeconds
        let ly = releasePoint.y + vy * throwTauSeconds
        let edge: Double = 24
        let off = lx < -edge || lx > w + edge || ly < -edge || ly > h + edge

        if let over = overThingId, over != id, speed < throwVelocityPtPerSec {
            return GestureInput(gesture: .stack, id: id, on: over)
        }
        if speed >= flickVelocityPtPerSec || (speed >= throwVelocityPtPerSec && off) {
            let k = max(abs(vx) / (w / 2), abs(vy) / (h / 2), 1e-6)
            let ex = clamp(w / 2 + vx / k, 8, w - 8)
            let ey = clamp(h / 2 + vy / k, 8, h - 8)
            return GestureInput(gesture: .flickAway, id: id, x: ex / w, y: ey / h)
        }
        let gesture: HandGesture = stacked ? .pullApart : (speed >= throwVelocityPtPerSec ? .throw : .drag)
        let margin = gesture == .throw ? min(w, h) * 0.08 : 8
        let fx = clamp(lx, margin, w - margin) / w
        let fy = clamp(ly, margin, h - margin) / h
        return GestureInput(gesture: gesture, id: id, x: fx, y: fy)
    }
}

/// Stateful undo stack wrapper around `TouchKernel` for a live Scene.
public final class HandUndoStack {
    public private(set) var steps: [UndoStep] = []
    public let limit: Int

    public init(limit: Int = 100) {
        self.limit = limit
    }

    public var canUndo: Bool { !steps.isEmpty }

    public func record(gesture: HandGesture, thingId: String, result: HandTransformResult) {
        steps.append(UndoStep(gesture: gesture, thingId: thingId, patch: result.patch, inverse: result.inverse))
        if steps.count > limit {
            steps.removeFirst(steps.count - limit)
        }
    }

    public func pop(for scene: Scene) -> (undid: HandGesture, thingId: String, patch: ScenePatch)? {
        guard let step = steps.popLast() else { return nil }
        let ids = Set(scene.things.map(\.id))
        let things = (step.inverse.things ?? []).filter { ids.contains($0.id) }
        let focus: String? = step.inverse.focus.map { ($0.isEmpty || ids.contains($0)) ? $0 : "" }
        let filtered = ScenePatch(caption: nil, things: things.isEmpty ? nil : things, focus: focus)
        return (step.gesture, step.thingId, filtered)
    }

    /// Drop undo steps referencing things removed by the mind's new scene.
    public func prune(for scene: Scene) {
        let ids = Set(scene.things.map(\.id))
        steps.removeAll { !ids.contains($0.thingId) }
    }
}
