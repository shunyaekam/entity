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
                    Text(statusLine)
                        .font(.system(size: 11, weight: .medium, design: .monospaced))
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
                .padding(.horizontal, 12)
                .padding(.vertical, 5)
                .background(
                    Capsule()
                        .fill(EntityTheme.surface.opacity(0.92))
                        .overlay(Capsule().stroke(EntityTheme.hairline.opacity(0.6), lineWidth: 0.75))
                )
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
                    TextField(voice.isPushToTalkPressed ? "Listening…" : "Ask…", text: $typedCommand)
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
        case .loadingModels(let s): return s
        case .error(let e): return e
        case .speaking: return voice.lastSpokenText.isEmpty ? "Speaking" : voice.lastSpokenText
        case .transcribing: return "Listening…"
        default: return ""
        }
    }

    private var statusColor: Color {
        switch voice.state {
        case .error: return EntityTheme.crimson
        case .transcribing: return EntityTheme.cyan
        case .speaking: return EntityTheme.emerald
        case .loadingModels: return EntityTheme.amber
        default: return EntityTheme.inkMuted
        }
    }

    private func submitText() {
        let t = typedCommand.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !t.isEmpty else { return }
        typedCommand = ""
        Task { await controller.sendSaid(t) }
    }
}
