import EntityNodeKit
import SwiftUI

/// High-throughput list & search of all coding-agent sessions across nodes (`session.seen`),
/// surfacing waiting, limited, and failed sessions first with one-tap continue/handoff.
public struct SessionsListView: View {
    @Bindable public var controller: NodeController
    public var onSelect: (Session) -> Void

    public init(controller: NodeController, onSelect: @escaping (Session) -> Void) {
        self.controller = controller
        self.onSelect = onSelect
    }

    private var store: SessionStore { controller.sessions }

    public var body: some View {
        VStack(spacing: 0) {
            // Search + telemetry counts
            VStack(spacing: 8) {
                HStack(spacing: 8) {
                    Image(systemName: "magnifyingglass")
                        .font(.system(size: 13))
                        .foregroundStyle(EntityTheme.inkMuted)
                    TextField("Search sessions, cwd, engine, transcript…", text: Binding(
                        get: { store.searchQuery },
                        set: { store.searchQuery = $0 }
                    ))
                    .textFieldStyle(.plain)
                    .font(.system(size: 13))
                    .foregroundStyle(EntityTheme.ink)
                    if !store.searchQuery.isEmpty {
                        Button { store.searchQuery = "" } label: {
                            Image(systemName: "xmark.circle.fill")
                                .foregroundStyle(EntityTheme.inkMuted)
                        }
                        .buttonStyle(.plain)
                    }
                }
                .padding(.horizontal, 10)
                .padding(.vertical, 8)
                .background(RoundedRectangle(cornerRadius: 9).fill(EntityTheme.elevated).overlay(RoundedRectangle(cornerRadius: 9).stroke(EntityTheme.hairline, lineWidth: 1)))

                // Status filter strip
                ScrollView(.horizontal, showsIndicators: false) {
                    HStack(spacing: 6) {
                        ForEach(SessionFilter.allCases) { f in
                            filterPill(f)
                        }
                    }
                }

                // Engine filter strip (only when multiple engines exist)
                if store.availableEngines.count > 1 {
                    ScrollView(.horizontal, showsIndicators: false) {
                        HStack(spacing: 6) {
                            enginePill(nil, label: "All Engines")
                            ForEach(store.availableEngines, id: \.self) { eng in
                                enginePill(eng, label: eng)
                            }
                        }
                    }
                }
            }
            .padding(12)
            .background(EntityTheme.surface)
            .overlay(alignment: .bottom) { Divider().overlay(EntityTheme.hairline) }

            // Session rows
            if store.filteredSessions.isEmpty {
                VStack(spacing: 8) {
                    Spacer()
                    Image(systemName: "terminal")
                        .font(.system(size: 24))
                        .foregroundStyle(EntityTheme.inkDim)
                    Text(store.allSessions.isEmpty ? "No agent sessions seen yet" : "No sessions match filter")
                        .font(.system(size: 13, weight: .medium, design: .monospaced))
                        .foregroundStyle(EntityTheme.inkMuted)
                    Text("Sessions stream from backdesk & Mac via session.seen")
                        .font(.system(size: 11))
                        .foregroundStyle(EntityTheme.inkDim)
                    Spacer()
                }
                .frame(maxWidth: .infinity)
            } else {
                ScrollView {
                    LazyVStack(spacing: 8) {
                        ForEach(store.filteredSessions) { session in
                            SessionRowView(
                                session: session,
                                handoff: store.handoffsByKey[session.key],
                                isSelected: controller.selectedSessionKey == session.key
                            )
                            .contentShape(Rectangle())
                            .onTapGesture {
                                onSelect(session)
                            }
                        }
                    }
                    .padding(12)
                }
            }
        }
        .background(EntityTheme.bg)
    }

    private func countFor(_ f: SessionFilter) -> Int? {
        switch f {
        case .all: return store.allSessions.count
        case .attention: return store.needsYouCount
        case .running: return store.runningCount
        case .limited: return store.limitedCount
        case .failed: return store.failedCount
        case .done: return nil
        }
    }

    private func filterPill(_ f: SessionFilter) -> some View {
        let active = store.statusFilter == f
        let count = countFor(f)
        let tint: Color = switch f {
        case .attention: EntityTheme.amber
        case .running: EntityTheme.cyan
        case .limited, .failed: EntityTheme.crimson
        default: EntityTheme.ink
        }
        return Button {
            store.statusFilter = f
        } label: {
            HStack(spacing: 4) {
                Text(f.rawValue)
                    .font(.system(size: 11.5, weight: .semibold))
                if let count, count > 0 {
                    Text("\(count)")
                        .font(.system(size: 10, weight: .bold, design: .monospaced))
                        .padding(.horizontal, 4.5)
                        .padding(.vertical, 1)
                        .background(Capsule().fill(active ? EntityTheme.bg.opacity(0.25) : tint.opacity(0.22)))
                }
            }
            .foregroundStyle(active ? EntityTheme.bg : (count ?? 0 > 0 ? tint : EntityTheme.inkMuted))
            .padding(.horizontal, 10)
            .padding(.vertical, 5)
            .background(Capsule().fill(active ? tint : EntityTheme.elevated))
        }
        .buttonStyle(.plain)
    }

    private func enginePill(_ engine: String?, label: String) -> some View {
        let active = store.engineFilter == engine
        return Button {
            store.engineFilter = engine
        } label: {
            Text(label)
                .font(.system(size: 10.5, weight: .medium, design: .monospaced))
                .foregroundStyle(active ? EntityTheme.bg : EntityTheme.inkMuted)
                .padding(.horizontal, 8)
                .padding(.vertical, 3.5)
                .background(Capsule().fill(active ? EntityTheme.ink : EntityTheme.bg))
                .overlay(Capsule().stroke(EntityTheme.hairline, lineWidth: active ? 0 : 1))
        }
        .buttonStyle(.plain)
    }
}

public struct SessionRowView: View {
    public let session: Session
    public let handoff: HandoffState?
    public let isSelected: Bool

    public init(session: Session, handoff: HandoffState?, isSelected: Bool) {
        self.session = session
        self.handoff = handoff
        self.isSelected = isSelected
    }

    private var failed: Bool { handoff?.isFailed == true }
    private var statusColor: Color { EntityTheme.color(for: session.status, failed: failed) }

    public var body: some View {
        VStack(alignment: .leading, spacing: 6) {
            HStack(spacing: 7) {
                Text(EntityTheme.glyph(for: session.status, failed: failed))
                    .font(.system(size: 12, weight: .bold, design: .monospaced))
                    .foregroundStyle(statusColor)

                Text(session.engine.uppercased())
                    .font(.system(size: 9.5, weight: .bold, design: .monospaced))
                    .foregroundStyle(EntityTheme.engineColor(session.engine))
                    .padding(.horizontal, 5)
                    .padding(.vertical, 1.5)
                    .background(RoundedRectangle(cornerRadius: 4).fill(EntityTheme.engineColor(session.engine).opacity(0.14)))

                Text(session.node)
                    .font(.system(size: 10, design: .monospaced))
                    .foregroundStyle(EntityTheme.inkMuted)

                Spacer()

                Text(EntityTheme.relativeAge(from: session.last))
                    .font(.system(size: 10.5, design: .monospaced))
                    .foregroundStyle(EntityTheme.inkDim)
            }

            Text(session.displayTitle)
                .font(.system(size: 13.5, weight: .semibold))
                .foregroundStyle(EntityTheme.ink)
                .lineLimit(2)

            HStack(spacing: 8) {
                if !session.shortCwd.isEmpty {
                    Text(session.shortCwd)
                        .font(.system(size: 10.5, design: .monospaced))
                        .foregroundStyle(EntityTheme.inkDim)
                        .lineLimit(1)
                }
                Spacer()
                Text("\(session.turns)t · \(EntityTheme.formatTokens(session.usage.total)) tok")
                    .font(.system(size: 10, design: .monospaced))
                    .foregroundStyle(EntityTheme.inkDim)
            }

            // Status / Limit / Handoff alert ribbon
            if session.status == .limited {
                HStack(spacing: 6) {
                    Image(systemName: "exclamationmark.triangle.fill")
                        .font(.system(size: 10))
                    Text("LIMITED · \(session.limit ?? "quota")")
                        .font(.system(size: 10, weight: .bold, design: .monospaced))
                    if let cd = EntityTheme.countdown(until: session.limitedUntil) {
                        Text("(\(cd))")
                            .font(.system(size: 10, design: .monospaced))
                    }
                    Spacer()
                    Text("Continue →")
                        .font(.system(size: 10, weight: .bold, design: .monospaced))
                }
                .foregroundStyle(EntityTheme.crimson)
                .padding(.horizontal, 8)
                .padding(.vertical, 4)
                .background(RoundedRectangle(cornerRadius: 6).fill(EntityTheme.crimson.opacity(0.14)))
            } else if let handoff {
                handoffBadge(handoff)
            } else if session.status == .waiting {
                HStack(spacing: 5) {
                    Text("WAITING FOR YOU")
                        .font(.system(size: 9.5, weight: .bold, design: .monospaced))
                    Spacer()
                    Text("Open · Approve / Answer →")
                        .font(.system(size: 9.5, design: .monospaced))
                }
                .foregroundStyle(EntityTheme.amber)
                .padding(.horizontal, 8)
                .padding(.vertical, 3.5)
                .background(RoundedRectangle(cornerRadius: 6).fill(EntityTheme.amber.opacity(0.12)))
            }
        }
        .padding(11)
        .background(
            RoundedRectangle(cornerRadius: 11, style: .continuous)
                .fill(isSelected ? EntityTheme.elevated : EntityTheme.surface)
        )
        .overlay(
            RoundedRectangle(cornerRadius: 11, style: .continuous)
                .stroke(isSelected ? EntityTheme.cyan : (session.status == .limited || failed ? EntityTheme.crimson.opacity(0.55) : EntityTheme.hairline), lineWidth: isSelected ? 1.5 : 1)
        )
    }

    @ViewBuilder
    private func handoffBadge(_ h: HandoffState) -> some View {
        switch h.phase {
        case .requested(let engines):
            Text("HANDOFF QUEUED → \(engines)")
                .font(.system(size: 10, weight: .bold, design: .monospaced))
                .foregroundStyle(EntityTheme.cyan)
        case .running(let engine, _, let hop):
            Text("HANDOFF RUNNING · \(engine) (hop \(hop + 1))")
                .font(.system(size: 10, weight: .bold, design: .monospaced))
                .foregroundStyle(EntityTheme.cyan)
        case .succeeded(let engine, _, _):
            Text("CONTINUED ON \(engine.uppercased()) ✓")
                .font(.system(size: 10, weight: .bold, design: .monospaced))
                .foregroundStyle(EntityTheme.emerald)
        case .failed(let err, _):
            Text("FAILED · \(err)")
                .font(.system(size: 10, weight: .bold, design: .monospaced))
                .foregroundStyle(EntityTheme.crimson)
                .lineLimit(1)
        }
    }
}
