import EntityNodeKit
import SwiftUI

/// Single floating obsidian glass capsule for voice + text input — zero footer bar bloat.
public struct VoiceDockView: View {
    @Bindable public var controller: NodeController
    @State private var typedCommand: String = ""

    public init(controller: NodeController) {
        self.controller = controller
    }

    private var voice: VoiceController { controller.voice }

    private var showVoicePill: Bool {
        if controller.isThinking { return true }
        switch voice.state {
        case .transcribing, .speaking, .loadingModels, .error:
            return true
        case .listening, .ready, .unloaded:
            return false
        }
    }

    public var body: some View {
        VStack(spacing: 6) {
            if showVoicePill {
                HStack(spacing: 8) {
                    if controller.isThinking && voice.state != .speaking {
                        ThinkingWaveDots(color: EntityTheme.cyan)
                    }
                    Text(statusLine)
                        .font(.system(size: 11.5, weight: .semibold, design: .monospaced))
                        .foregroundStyle(statusColor)
                        .lineLimit(1)

                    if voice.state == .speaking {
                        Button {
                            voice.hush(notifyCore: true)
                        } label: {
                            Text("HUSH")
                                .font(.system(size: 9.5, weight: .bold, design: .monospaced))
                                .foregroundStyle(EntityTheme.bg)
                                .padding(.horizontal, 8)
                                .padding(.vertical, 3)
                                .background(Capsule().fill(EntityTheme.amber))
                        }
                        .buttonStyle(.plain)
                        .accessibilityIdentifier("voice-hush-button")
                    }
                }
                .padding(.horizontal, 13)
                .padding(.vertical, 6)
                .background(
                    Capsule()
                        .fill(EntityTheme.surface.opacity(0.94))
                        .overlay(
                            Capsule().stroke(
                                controller.isThinking ? EntityTheme.cyan.opacity(0.65) : EntityTheme.hairline.opacity(0.6),
                                lineWidth: controller.isThinking ? 1.0 : 0.75
                            )
                        )
                        .shadow(color: controller.isThinking ? EntityTheme.cyan.opacity(0.28) : .clear, radius: 10)
                )
                .transition(.opacity.combined(with: .scale(scale: 0.96)))
            }

            HStack(spacing: 6) {
                // Hands-free live toggle
                Button {
                    Task {
                        await voice.setMode(voice.mode == .handsFree ? .off : .handsFree)
                    }
                } label: {
                    Image(systemName: voice.mode == .handsFree ? "waveform.circle.fill" : "waveform")
                        .font(.system(size: 15, weight: .semibold))
                        .foregroundStyle(voice.mode == .handsFree ? EntityTheme.bg : EntityTheme.inkMuted)
                        .frame(width: 34, height: 34)
                        .background(Circle().fill(voice.mode == .handsFree ? EntityTheme.cyan : Color.clear))
                }
                .buttonStyle(.plain)
                .accessibilityIdentifier("voice-handsfree-toggle")

                // Push-to-Talk hold mic
                Image(systemName: voice.isPushToTalkPressed ? "mic.fill" : "mic")
                    .font(.system(size: 14, weight: .semibold))
                    .foregroundStyle(voice.isPushToTalkPressed ? EntityTheme.bg : EntityTheme.inkMuted)
                    .frame(width: 34, height: 34)
                    .background(Circle().fill(voice.isPushToTalkPressed ? EntityTheme.amber : Color.clear))
                    .gesture(
                        DragGesture(minimumDistance: 0)
                            .onChanged { _ in
                                if !voice.isPushToTalkPressed {
                                    if voice.mode != .pushToTalk {
                                        Task {
                                            await voice.setMode(.pushToTalk)
                                            voice.beginPushToTalk()
                                        }
                                    } else {
                                        voice.beginPushToTalk()
                                    }
                                }
                            }
                            .onEnded { _ in
                                voice.endPushToTalk()
                            }
                    )
                    .accessibilityIdentifier("voice-ptt-button")

                if !voice.livePartialText.isEmpty {
                    Text(voice.livePartialText)
                        .font(.system(size: 14.5, weight: .medium))
                        .foregroundStyle(EntityTheme.cyan)
                        .lineLimit(2)
                        .frame(maxWidth: .infinity, alignment: .leading)
                } else {
                    TextField(
                        voice.isPushToTalkPressed
                            ? "Listening…"
                            : (controller.isThinking
                                ? "Thinking… speak to steer"
                                : (controller.selectedProject.map { "Tell \($0.name)…" } ?? "Point at a project, or ask…")),
                        text: $typedCommand
                    )
                        .textFieldStyle(.plain)
                        .font(.system(size: 14.5))
                        .foregroundStyle(EntityTheme.ink)
                        .onSubmit { submitText() }
                }

                Button(action: submitText) {
                    Image(systemName: "arrow.up.circle.fill")
                        .font(.system(size: 25))
                        .foregroundStyle(
                            typedCommand.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
                                ? (controller.isThinking ? EntityTheme.cyan.opacity(0.45) : EntityTheme.inkDim)
                                : EntityTheme.cyan
                        )
                }
                .buttonStyle(.plain)
                .disabled(typedCommand.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
                .accessibilityIdentifier("command-send-button")
            }
            .padding(.horizontal, 7)
            .padding(.vertical, 6)
            .frame(maxWidth: 520)
            .background(
                Capsule()
                    .fill(EntityTheme.surface.opacity(0.86))
                    .overlay(
                        Capsule()
                            .stroke(
                                controller.isThinking
                                    ? EntityTheme.cyan.opacity(0.55)
                                    : (voice.mode == .handsFree ? EntityTheme.cyan.opacity(0.35) : EntityTheme.hairline.opacity(0.65)),
                                lineWidth: 0.9
                            )
                    )
                    .shadow(color: .black.opacity(0.45), radius: 14, y: 6)
            )
        }
        .padding(.horizontal, 14)
        .padding(.bottom, 12)
    }

    private var statusLine: String {
        switch voice.state {
        case .error(let e): return e
        case .speaking: return voice.lastSpokenText.isEmpty ? "Speaking" : voice.lastSpokenText
        case .loadingModels(let s): return s
        case .transcribing: return "Finalizing…"
        default:
            if controller.isThinking {
                return voice.thinkingCue ?? "Thinking…"
            }
            return ""
        }
    }

    private var statusColor: Color {
        switch voice.state {
        case .error: return EntityTheme.crimson
        case .speaking: return EntityTheme.emerald
        case .loadingModels: return EntityTheme.amber
        case .transcribing: return EntityTheme.cyan
        default:
            return controller.isThinking ? EntityTheme.cyan : EntityTheme.inkMuted
        }
    }

    private func submitText() {
        let t = typedCommand.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !t.isEmpty else { return }
        typedCommand = ""
        if let p = controller.selectedProject {
            Task { await controller.work(on: p, t) }
        } else {
            Task { await controller.sendSaid(t) }
        }
    }
}

private struct ThinkingWaveDots: View {
    let color: Color

    var body: some View {
        TimelineView(.animation(minimumInterval: 1.0 / 12.0)) { tl in
            let phase = tl.date.timeIntervalSinceReferenceDate * 4.5
            HStack(spacing: 3) {
                ForEach(0..<3, id: \.self) { idx in
                    let wave = 0.5 + 0.5 * sin(phase - Double(idx) * 0.9)
                    Circle()
                        .fill(color)
                        .frame(width: 5, height: 5)
                        .scaleEffect(0.72 + 0.45 * wave)
                        .opacity(0.35 + 0.65 * wave)
                }
            }
        }
    }
}
