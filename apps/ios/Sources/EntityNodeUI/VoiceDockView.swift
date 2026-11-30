import EntityNodeKit
import SwiftUI

/// Sleek, low-text voice & command dock reusing `EntityFaceCore` (Parakeet TDT v3 STT + Kokoro 82M ANE TTS + Smart Turn v3.2):
/// - Hands-Free toggle (`waveform`), Push-to-Talk mic hold button, crisp text command input, and send action.
/// - Voice telemetry strip appears ONLY while actively listening, transcribing, speaking, loading, or errored.
public struct VoiceDockView: View {
    @Bindable public var controller: NodeController
    @State private var typedCommand: String = ""

    public init(controller: NodeController) {
        self.controller = controller
    }

    private var voice: VoiceController { controller.voice }

    private var showVoiceStrip: Bool {
        switch voice.state {
        case .listening, .transcribing, .speaking, .loadingModels, .error:
            return true
        case .ready, .unloaded:
            return voice.mode == .handsFree
        }
    }

    public var body: some View {
        VStack(spacing: 6) {
            if showVoiceStrip {
                HStack(spacing: 8) {
                    VoiceWaveformBars(level: voice.audioLevel, active: voice.state == .listening || voice.state == .speaking)
                        .frame(width: 24, height: 13)

                    Text(statusLine)
                        .font(.system(size: 11, weight: .medium, design: .monospaced))
                        .foregroundStyle(statusColor)
                        .lineLimit(1)

                    Spacer()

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
                .padding(.horizontal, 6)
            }

            HStack(spacing: 7) {
                // Hands-free toggle (icon-first, low text)
                Button {
                    Task {
                        await voice.setMode(voice.mode == .handsFree ? .off : .handsFree)
                    }
                } label: {
                    Image(systemName: voice.mode == .handsFree ? "waveform.circle.fill" : "waveform")
                        .font(.system(size: 15, weight: .semibold))
                        .foregroundStyle(voice.mode == .handsFree ? EntityTheme.bg : EntityTheme.inkMuted)
                        .frame(width: 36, height: 36)
                        .background(Circle().fill(voice.mode == .handsFree ? EntityTheme.cyan : EntityTheme.elevated))
                        .overlay(Circle().stroke(voice.mode == .handsFree ? Color.clear : EntityTheme.hairline, lineWidth: 1))
                }
                .buttonStyle(.plain)
                .accessibilityIdentifier("voice-handsfree-toggle")

                // Push-to-Talk hold mic button
                Image(systemName: voice.isPushToTalkPressed ? "mic.fill" : "mic")
                    .font(.system(size: 14, weight: .semibold))
                    .foregroundStyle(voice.isPushToTalkPressed ? EntityTheme.bg : EntityTheme.ink)
                    .frame(width: 36, height: 36)
                    .background(Circle().fill(voice.isPushToTalkPressed ? EntityTheme.amber : EntityTheme.elevated))
                    .overlay(Circle().stroke(voice.mode == .pushToTalk ? EntityTheme.cyan : EntityTheme.hairline, lineWidth: 1))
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

                // Clean command input pill
                HStack(spacing: 6) {
                    TextField("Ask or command…", text: $typedCommand)
                        .textFieldStyle(.plain)
                        .font(.system(size: 14))
                        .foregroundStyle(EntityTheme.ink)
                        .onSubmit { submitText() }

                    Button(action: submitText) {
                        Image(systemName: "arrow.up.circle.fill")
                            .font(.system(size: 24))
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
                .padding(.leading, 13)
                .padding(.trailing, 6)
                .padding(.vertical, 6)
                .background(
                    Capsule()
                        .fill(EntityTheme.surface)
                        .overlay(
                            Capsule()
                                .stroke(controller.isThinking ? EntityTheme.cyan.opacity(0.45) : EntityTheme.hairline, lineWidth: 1)
                        )
                )
            }
        }
        .padding(.horizontal, 12)
        .padding(.top, 6)
        .padding(.bottom, 10)
        .background(EntityTheme.bg.opacity(0.96))
    }

    private var statusLine: String {
        switch voice.state {
        case .loadingModels(let s): return s
        case .error(let e): return e
        case .speaking: return voice.lastSpokenText.isEmpty ? "Speaking…" : voice.lastSpokenText
        case .transcribing: return "Transcribing…"
        case .listening: return voice.mode == .handsFree ? "Listening (live)" : "Listening…"
        case .ready, .unloaded: return "Live voice ready"
        }
    }

    private var statusColor: Color {
        switch voice.state {
        case .error: return EntityTheme.crimson
        case .listening, .transcribing: return EntityTheme.cyan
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

private struct VoiceWaveformBars: View {
    let level: Float
    let active: Bool

    var body: some View {
        HStack(spacing: 2.5) {
            ForEach(0..<5, id: \.self) { i in
                let scale = active ? max(0.2, min(1.0, Double(level) * [0.6, 1.0, 1.25, 0.9, 0.55][i] + 0.18)) : 0.2
                RoundedRectangle(cornerRadius: 1.5)
                    .fill(active ? EntityTheme.cyan : EntityTheme.inkDim)
                    .frame(width: 2.5, height: 13 * scale)
            }
        }
    }
}
