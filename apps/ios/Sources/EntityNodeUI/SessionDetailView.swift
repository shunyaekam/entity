import EntityNodeKit
import SwiftUI

/// Detailed live transcript & control surface for an agent session:
/// - Streams `TranscriptLine`s (`user`, `text`, `tool_call`, `tool_result`, `spawn`, `done`)
/// - Approve / Answer bar when waiting (explicit ✓ gate for approval, or steer directly)
/// - One-tap "Continue on another engine" sheet sending `session.continue` with engine fallback chain
public struct SessionDetailView: View {
    @Bindable public var controller: NodeController
    public let session: Session
    public var onBack: (() -> Void)?

    @State private var replyText: String = ""
    @State private var showingContinueSheet: Bool = false
    @State private var armApprove: Bool = false

    public init(controller: NodeController, session: Session, onBack: (() -> Void)? = nil) {
        self.controller = controller
        self.session = session
        self.onBack = onBack
    }

    private var lines: [TranscriptLine] { controller.sessions.transcript(forKey: session.key) }
    private var handoff: HandoffState? { controller.sessions.handoffsByKey[session.key] }
    private var isLoading: Bool { controller.sessions.loadingTranscriptFor.contains(session.key) }
    private var loadError: String? { controller.sessions.transcriptErrorByKey[session.key] }

    public var body: some View {
        VStack(spacing: 0) {
            headerBar

            if let handoff {
                handoffBanner(handoff)
            } else if session.status == .limited {
                limitedBanner
            }

            // Live transcript stream
            ScrollViewReader { proxy in
                ScrollView {
                    LazyVStack(alignment: .leading, spacing: 8) {
                        if lines.isEmpty {
                            emptyTranscriptPlaceholder
                        } else {
                            ForEach(lines) { line in
                                TranscriptRowView(line: line)
                                    .id(line.id)
                            }
                        }
                    }
                    .padding(14)
                }
                .onChange(of: lines.count) { _, _ in
                    if let last = lines.last {
                        withAnimation(.easeOut(duration: 0.2)) {
                            proxy.scrollTo(last.id, anchor: .bottom)
                        }
                    }
                }
            }

            // Waiting / Approve / Answer / Steer dock
            controlBar
        }
        .background(EntityTheme.bg)
        .sheet(isPresented: $showingContinueSheet) {
            ContinueEngineSheet(session: session) { engines, text, native in
                Task {
                    await controller.continueSession(session, engines: engines, text: text, native: native)
                }
            }
        }
    }

    private var headerBar: some View {
        VStack(alignment: .leading, spacing: 6) {
            HStack(spacing: 8) {
                if let onBack {
                    Button(action: onBack) {
                        Image(systemName: "chevron.left")
                            .font(.system(size: 13, weight: .bold))
                            .foregroundStyle(EntityTheme.cyan)
                            .padding(6)
                            .background(Circle().fill(EntityTheme.elevated))
                    }
                    .buttonStyle(.plain)
                }

                Text(EntityTheme.glyph(for: session.status, failed: handoff?.isFailed == true))
                    .font(.system(size: 13, weight: .bold, design: .monospaced))
                    .foregroundStyle(EntityTheme.color(for: session.status, failed: handoff?.isFailed == true))

                Text(session.displayTitle)
                    .font(.system(size: 15, weight: .bold))
                    .foregroundStyle(EntityTheme.ink)
                    .lineLimit(1)

                Spacer()

                Button {
                    controller.refreshSessionTranscript(key: session.key)
                } label: {
                    Image(systemName: "arrow.clockwise")
                        .font(.system(size: 12, weight: .semibold))
                        .foregroundStyle(EntityTheme.inkMuted)
                        .padding(6)
                        .background(RoundedRectangle(cornerRadius: 7).fill(EntityTheme.elevated))
                }
                .buttonStyle(.plain)

                Button {
                    showingContinueSheet = true
                } label: {
                    HStack(spacing: 4) {
                        Image(systemName: "arrow.triangle.branch")
                            .font(.system(size: 11, weight: .bold))
                        Text("Continue…")
                            .font(.system(size: 11.5, weight: .bold, design: .monospaced))
                    }
                    .foregroundStyle(EntityTheme.bg)
                    .padding(.horizontal, 10)
                    .padding(.vertical, 6)
                    .background(RoundedRectangle(cornerRadius: 8).fill(session.status == .limited ? EntityTheme.crimson : EntityTheme.cyan))
                }
                .buttonStyle(.plain)
                .accessibilityIdentifier("session-continue-button")
            }

            HStack(spacing: 10) {
                Text(session.engine.uppercased())
                    .font(.system(size: 10, weight: .bold, design: .monospaced))
                    .foregroundStyle(EntityTheme.engineColor(session.engine))
                Text("@\(session.node)")
                    .font(.system(size: 10.5, design: .monospaced))
                    .foregroundStyle(EntityTheme.inkMuted)
                if !session.shortCwd.isEmpty {
                    Text(session.shortCwd)
                        .font(.system(size: 10.5, design: .monospaced))
                        .foregroundStyle(EntityTheme.inkDim)
                        .lineLimit(1)
                }
                Spacer()
                Text("\(session.turns) turns · \(EntityTheme.formatTokens(session.usage.total)) tok")
                    .font(.system(size: 10, design: .monospaced))
                    .foregroundStyle(EntityTheme.inkDim)
            }
        }
        .padding(12)
        .background(EntityTheme.surface)
        .overlay(alignment: .bottom) { Divider().overlay(EntityTheme.hairline) }
    }

    private var limitedBanner: some View {
        HStack(spacing: 10) {
            Image(systemName: "exclamationmark.octagon.fill")
                .foregroundStyle(EntityTheme.crimson)
            VStack(alignment: .leading, spacing: 2) {
                Text("\(session.engine.uppercased()) LIMIT REACHED · \(session.limit ?? "usage window")")
                    .font(.system(size: 10.5, weight: .bold, design: .monospaced))
                    .foregroundStyle(EntityTheme.crimson)
                Text(EntityTheme.countdown(until: session.limitedUntil) ?? "Hand off to another engine to keep moving.")
                    .font(.system(size: 11.5))
                    .foregroundStyle(EntityTheme.inkMuted)
            }
            Spacer()
            Button {
                let fallback = defaultFallbackEngines(for: session.engine)
                Task { await controller.continueSession(session, engines: fallback, text: nil, native: false) }
            } label: {
                Text("Handoff → \(defaultFallbackEngines(for: session.engine))")
                    .font(.system(size: 11, weight: .bold, design: .monospaced))
                    .foregroundStyle(EntityTheme.bg)
                    .padding(.horizontal, 10)
                    .padding(.vertical, 6)
                    .background(RoundedRectangle(cornerRadius: 7).fill(EntityTheme.crimson))
            }
            .buttonStyle(.plain)
        }
        .padding(.horizontal, 12)
        .padding(.vertical, 9)
        .background(EntityTheme.crimson.opacity(0.12))
        .overlay(alignment: .bottom) { Divider().overlay(EntityTheme.crimson.opacity(0.35)) }
    }

    @ViewBuilder
    private func handoffBanner(_ h: HandoffState) -> some View {
        let color: Color = switch h.phase {
        case .requested, .running: EntityTheme.cyan
        case .succeeded: EntityTheme.emerald
        case .failed: EntityTheme.crimson
        }
        let text: String = switch h.phase {
        case .requested(let eng): "Dispatched session.continue → \(eng) on \(session.node)…"
        case .running(let eng, let agent, let hop): "Running handoff on \(eng) (agent \(agent), hop \(hop + 1))…"
        case .succeeded(let eng, let sid, _): "Continued on \(eng)\(sid.map { " (\($0.prefix(8)))" } ?? "") ✓"
        case .failed(let err, _): "Continue failed: \(err)"
        }
        HStack(spacing: 8) {
            Circle().fill(color).frame(width: 7, height: 7)
            Text(text)
                .font(.system(size: 11, weight: .semibold, design: .monospaced))
                .foregroundStyle(color)
                .lineLimit(2)
            Spacer()
        }
        .padding(.horizontal, 12)
        .padding(.vertical, 8)
        .background(color.opacity(0.12))
        .overlay(alignment: .bottom) { Divider().overlay(color.opacity(0.3)) }
    }

    private var emptyTranscriptPlaceholder: some View {
        VStack(alignment: .leading, spacing: 8) {
            if isLoading {
                HStack(spacing: 8) {
                    ProgressView().tint(EntityTheme.cyan)
                    Text("Fetching transcript from \(session.node)…")
                        .font(.system(size: 12, design: .monospaced))
                        .foregroundStyle(EntityTheme.inkMuted)
                }
            } else if let loadError {
                Text("Transcript unavailable: \(loadError)")
                    .font(.system(size: 12, design: .monospaced))
                    .foregroundStyle(EntityTheme.crimson)
            } else {
                if let first = session.first, !first.isEmpty {
                    Text("FIRST PROMPT")
                        .font(.system(size: 9.5, weight: .bold, design: .monospaced))
                        .foregroundStyle(EntityTheme.inkDim)
                    Text(first)
                        .font(.system(size: 13))
                        .foregroundStyle(EntityTheme.ink)
                        .padding(10)
                        .frame(maxWidth: .infinity, alignment: .leading)
                        .background(RoundedRectangle(cornerRadius: 9).fill(EntityTheme.surface))
                }
                Text("No live transcript steps buffered yet. Tap refresh or send a continue/steer prompt.")
                    .font(.system(size: 11.5, design: .monospaced))
                    .foregroundStyle(EntityTheme.inkDim)
            }
        }
        .padding(.vertical, 20)
    }

    private var controlBar: some View {
        VStack(spacing: 8) {
            if session.status == .waiting {
                HStack(spacing: 8) {
                    Image(systemName: "hand.raised.fill")
                        .font(.system(size: 11))
                        .foregroundStyle(EntityTheme.amber)
                    Text("WAITING FOR YOU")
                        .font(.system(size: 10, weight: .bold, design: .monospaced))
                        .foregroundStyle(EntityTheme.amber)
                    Spacer()
                    if armApprove {
                        Button("Cancel") { armApprove = false }
                            .font(.system(size: 11, design: .monospaced))
                            .foregroundStyle(EntityTheme.inkMuted)
                            .buttonStyle(.plain)
                        Button {
                            armApprove = false
                            Task {
                                await controller.continueSession(session, engines: session.engine, text: "Approved. Proceed.", native: true)
                            }
                        } label: {
                            Text("Confirm Approve ✓")
                                .font(.system(size: 11, weight: .bold, design: .monospaced))
                                .foregroundStyle(EntityTheme.bg)
                                .padding(.horizontal, 10)
                                .padding(.vertical, 5)
                                .background(RoundedRectangle(cornerRadius: 7).fill(EntityTheme.emerald))
                        }
                        .buttonStyle(.plain)
                    } else {
                        Button {
                            armApprove = true
                        } label: {
                            Text("Approve ✓")
                                .font(.system(size: 11, weight: .bold, design: .monospaced))
                                .foregroundStyle(EntityTheme.bg)
                                .padding(.horizontal, 10)
                                .padding(.vertical, 5)
                                .background(RoundedRectangle(cornerRadius: 7).fill(EntityTheme.amber))
                        }
                        .buttonStyle(.plain)
                        .accessibilityIdentifier("session-approve-button")
                    }
                }
            }

            HStack(spacing: 8) {
                TextField("Answer or steer \(session.engine) on \(session.node)…", text: $replyText)
                    .textFieldStyle(.plain)
                    .font(.system(size: 13))
                    .foregroundStyle(EntityTheme.ink)
                    .padding(.horizontal, 10)
                    .padding(.vertical, 8)
                    .background(RoundedRectangle(cornerRadius: 9).fill(EntityTheme.elevated).overlay(RoundedRectangle(cornerRadius: 9).stroke(EntityTheme.hairline, lineWidth: 1)))
                    .onSubmit { sendReply() }

                Button(action: sendReply) {
                    Image(systemName: "arrow.up.circle.fill")
                        .font(.system(size: 26))
                        .foregroundStyle(replyText.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty ? EntityTheme.inkDim : EntityTheme.cyan)
                }
                .buttonStyle(.plain)
                .disabled(replyText.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
            }
        }
        .padding(12)
        .background(EntityTheme.surface)
        .overlay(alignment: .top) { Divider().overlay(EntityTheme.hairline) }
    }

    private func sendReply() {
        let trimmed = replyText.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty else { return }
        replyText = ""
        Task {
            await controller.continueSession(session, engines: session.engine, text: trimmed, native: true)
        }
    }

    private func defaultFallbackEngines(for current: String) -> String {
        switch current.lowercased() {
        case "claude": return "codex,agy"
        case "codex": return "claude,agy"
        case "agy", "antigravity": return "codex,claude"
        default: return "claude,codex,agy"
        }
    }
}

private struct TranscriptRowView: View {
    let line: TranscriptLine

    var body: some View {
        let text = line.content.displayText
        VStack(alignment: .leading, spacing: 4) {
            HStack(spacing: 6) {
                Text(roleLabel)
                    .font(.system(size: 9.5, weight: .bold, design: .monospaced))
                    .foregroundStyle(roleColor)
                if !line.model.isEmpty {
                    Text(line.model)
                        .font(.system(size: 9.5, design: .monospaced))
                        .foregroundStyle(EntityTheme.inkDim)
                }
                Spacer()
                Text(timeString(line.time))
                    .font(.system(size: 9.5, design: .monospaced))
                    .foregroundStyle(EntityTheme.inkDim)
            }
            Text(text.isEmpty ? "—" : text)
                .font(isCodeLike ? .system(size: 11.5, design: .monospaced) : .system(size: 13))
                .foregroundStyle(isCodeLike ? EntityTheme.inkMuted : EntityTheme.ink)
                .textSelection(.enabled)
                .fixedSize(horizontal: false, vertical: true)
        }
        .padding(10)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(RoundedRectangle(cornerRadius: 9).fill(rowBackground))
        .overlay(RoundedRectangle(cornerRadius: 9).stroke(rowBorder, lineWidth: 1))
    }

    private var isCodeLike: Bool {
        line.type == .toolCall || line.type == .toolResult || line.type == .spawn
    }

    private var roleLabel: String {
        switch line.type {
        case .user: return "YOU"
        case .text: return "AGENT"
        case .toolCall: return "TOOL CALL"
        case .toolResult: return "TOOL RESULT"
        case .spawn: return "SPAWN"
        case .done: return "DONE ✓"
        }
    }

    private var roleColor: Color {
        switch line.type {
        case .user: return EntityTheme.cyan
        case .text: return EntityTheme.ink
        case .toolCall: return EntityTheme.amber
        case .toolResult: return EntityTheme.inkMuted
        case .spawn: return EntityTheme.cyan
        case .done: return EntityTheme.emerald
        }
    }

    private var rowBackground: Color {
        switch line.type {
        case .user: return EntityTheme.cyan.opacity(0.08)
        case .toolCall, .toolResult: return Color.black.opacity(0.35)
        case .done: return EntityTheme.emerald.opacity(0.08)
        default: return EntityTheme.surface
        }
    }

    private var rowBorder: Color {
        switch line.type {
        case .user: return EntityTheme.cyan.opacity(0.28)
        case .done: return EntityTheme.emerald.opacity(0.3)
        default: return EntityTheme.hairline.opacity(0.7)
        }
    }

    private func timeString(_ d: Date) -> String {
        let f = DateFormatter()
        f.dateFormat = "HH:mm:ss"
        return f.string(from: d)
    }
}

private struct ContinueEngineSheet: View {
    let session: Session
    let onSubmit: (String, String?, Bool) -> Void
    @Environment(\.dismiss) private var dismiss

    @State private var engineChain: String = "codex,agy"
    @State private var steeringText: String = ""
    @State private var nativeResume: Bool = false

    private let presets = ["codex,agy", "claude,codex,agy", "agy,codex", "gemini,codex"]

    var body: some View {
        NavigationStack {
            VStack(alignment: .leading, spacing: 14) {
                Text("Hands a 24 KB context pack (all prompts, touched files, recent verbatim steps) to the next available engine on \(session.node). Original session files stay untouched.")
                    .font(.system(size: 12.5))
                    .foregroundStyle(EntityTheme.inkMuted)

                VStack(alignment: .leading, spacing: 6) {
                    Text("ENGINE FALLBACK CHAIN")
                        .font(.system(size: 10, weight: .bold, design: .monospaced))
                        .foregroundStyle(EntityTheme.inkDim)
                    TextField("codex,agy", text: $engineChain)
                        .textFieldStyle(.plain)
                        .font(.system(size: 13, design: .monospaced))
                        .foregroundStyle(EntityTheme.ink)
                        .padding(10)
                        .background(RoundedRectangle(cornerRadius: 8).fill(EntityTheme.elevated).overlay(RoundedRectangle(cornerRadius: 8).stroke(EntityTheme.hairline, lineWidth: 1)))

                    ScrollView(.horizontal, showsIndicators: false) {
                        HStack(spacing: 6) {
                            ForEach(presets, id: \.self) { p in
                                Button(p) { engineChain = p }
                                    .font(.system(size: 11, design: .monospaced))
                                    .foregroundStyle(engineChain == p ? EntityTheme.bg : EntityTheme.inkMuted)
                                    .padding(.horizontal, 9)
                                    .padding(.vertical, 5)
                                    .background(Capsule().fill(engineChain == p ? EntityTheme.cyan : EntityTheme.elevated))
                                    .buttonStyle(.plain)
                            }
                        }
                    }
                }

                VStack(alignment: .leading, spacing: 6) {
                    Text("STEERING NOTE (OPTIONAL)")
                        .font(.system(size: 10, weight: .bold, design: .monospaced))
                        .foregroundStyle(EntityTheme.inkDim)
                    TextField("e.g. Finish the unit tests and open a summary", text: $steeringText)
                        .textFieldStyle(.plain)
                        .font(.system(size: 13))
                        .foregroundStyle(EntityTheme.ink)
                        .padding(10)
                        .background(RoundedRectangle(cornerRadius: 8).fill(EntityTheme.elevated).overlay(RoundedRectangle(cornerRadius: 8).stroke(EntityTheme.hairline, lineWidth: 1)))
                }

                Toggle(isOn: $nativeResume) {
                    VStack(alignment: .leading, spacing: 2) {
                        Text("Native resume (same engine & node)")
                            .font(.system(size: 13, weight: .medium))
                            .foregroundStyle(EntityTheme.ink)
                        Text("Claude uses --fork-session; cross-engine always uses a handoff pack.")
                            .font(.system(size: 11))
                            .foregroundStyle(EntityTheme.inkMuted)
                    }
                }
                .tint(EntityTheme.cyan)

                Spacer()

                Button {
                    onSubmit(engineChain, steeringText.isEmpty ? nil : steeringText, nativeResume)
                    dismiss()
                } label: {
                    Text("Send session.continue → \(engineChain)")
                        .font(.system(size: 13.5, weight: .bold, design: .monospaced))
                        .foregroundStyle(EntityTheme.bg)
                        .frame(maxWidth: .infinity)
                        .padding(.vertical, 12)
                        .background(RoundedRectangle(cornerRadius: 10).fill(EntityTheme.cyan))
                }
                .buttonStyle(.plain)
            }
            .padding(16)
            .background(EntityTheme.bg)
            .navigationTitle("Continue Session")
            #if os(iOS)
            .navigationBarTitleDisplayMode(.inline)
            #endif
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button("Cancel") { dismiss() }
                }
            }
        }
        .onAppear {
            engineChain = session.engine == "claude" ? "codex,agy" : "claude,codex,agy"
        }
    }
}
