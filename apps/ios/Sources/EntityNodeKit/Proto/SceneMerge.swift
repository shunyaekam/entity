import Foundation

/// Exact parity with `Scene::apply`, `Scene::keep_hand`, and `ScenePatch::hand_only` in `crates/proto/src/lib.rs`
/// and `apps/shell/src/touch.js`.
extension SceneThing {
    mutating func tidyHand() {
        if open == false { open = nil }
        if let a = at {
            if a.count != 2 {
                at = nil
            } else {
                at = a.map { ($0 * 1000).rounded() / 1000 }
            }
        }
        if z == 0.0 { z = nil }
        if on == "" || on == id { on = nil }
    }
}

extension ScenePatch {
    /// Only the hand fields (`open`, `at`, `z`, `on`, `focus`) of things already in `scene`.
    /// Everything else (`caption`, `label`, `state`, `body`, new things) is dropped.
    public func handOnly(in scene: Scene) -> ScenePatch {
        let ids = Set(scene.things.map(\.id))
        let filteredThings: [ThingPatch] = (things ?? []).compactMap { tp in
            guard ids.contains(tp.id) else { return nil }
            let h = ThingPatch(id: tp.id, open: tp.open, at: tp.at, z: tp.z, on: tp.on)
            return h.hasHandFields ? h : nil
        }
        let f = focus.flatMap { ($0.isEmpty || ids.contains($0)) ? $0 : nil }
        return ScenePatch(caption: nil, things: filteredThings.isEmpty ? nil : filteredThings, focus: f)
    }

    /// True iff this patch touches only hand fields of things already present in `scene`.
    public func isHandPatch(in scene: Scene) -> Bool {
        if caption != nil { return false }
        let ids = Set(scene.things.map(\.id))
        if let f = focus, !f.isEmpty, !ids.contains(f) { return false }
        for tp in things ?? [] {
            guard ids.contains(tp.id) else { return false }
            if tp.hasNonHandFields { return false }
        }
        return true
    }
}

extension Scene {
    public func thing(id: String) -> SceneThing? {
        things.first { $0.id == id }
    }

    /// Merge a patch into this scene, returning the merged Scene.
    public func applying(_ patch: ScenePatch) -> Scene {
        var s = self
        s.apply(patch)
        return s
    }

    /// Mutating merge matching `crates/proto::Scene::apply`.
    public mutating func apply(_ patch: ScenePatch) {
        if let c = patch.caption { caption = c }
        for tp in patch.things ?? [] {
            if let idx = things.firstIndex(where: { $0.id == tp.id }) {
                if let v = tp.label { things[idx].label = v }
                if let v = tp.sub { things[idx].sub = v }
                if let v = tp.state { things[idx].state = v }
                if let v = tp.kind { things[idx].kind = v }
                if let v = tp.icon { things[idx].icon = v }
                if let v = tp.body { things[idx].body = v }
                if let v = tp.size { things[idx].size = v }
                if let v = tp.open { things[idx].open = v }
                if let v = tp.at { things[idx].at = v }
                if let v = tp.z { things[idx].z = v }
                if let v = tp.on { things[idx].on = v }
                things[idx].tidyHand()
            } else if let l = tp.label, let k = tp.kind {
                var added = SceneThing(
                    id: tp.id,
                    label: l,
                    sub: tp.sub,
                    state: tp.state ?? .idle,
                    kind: k,
                    icon: tp.icon,
                    body: tp.body,
                    size: tp.size,
                    open: tp.open,
                    at: tp.at,
                    z: tp.z,
                    on: tp.on
                )
                added.tidyHand()
                things.append(added)
            }
        }
        if let f = patch.focus { focus = f }
        tidyFocus()
    }

    private mutating func tidyFocus() {
        if let f = focus, f.isEmpty || !things.contains(where: { $0.id == f }) {
            focus = nil
        }
    }

    /// Mind wins, field by field: hand fields this new scene leaves out are preserved from `prev`
    /// for things still on screen; fields the mind explicitly sets win.
    public mutating func keepHand(from prev: Scene) {
        let prevById = Dictionary(uniqueKeysWithValues: prev.things.map { ($0.id, $0) })
        for i in things.indices {
            if let old = prevById[things[i].id] {
                if things[i].open == nil { things[i].open = old.open }
                if things[i].at == nil { things[i].at = old.at }
                if things[i].z == nil { things[i].z = old.z }
                if things[i].on == nil { things[i].on = old.on }
            }
            things[i].tidyHand()
        }
        if focus == nil { focus = prev.focus }
        tidyFocus()
    }

    public func keepingHand(from prev: Scene) -> Scene {
        var s = self
        s.keepHand(from: prev)
        return s
    }
}
