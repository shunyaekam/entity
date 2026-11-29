import EntityNodeKit
import SwiftUI

/// Compact voice & command dock reusing `EntityFaceCore` (Parakeet TDT v3 STT + Kokoro 82M ANE TTS + Smart Turn v3.2):
/// - Push-to-Talk button (hold to speak, release to send `you.said`, auto barge-in)
/// - Hands-Free toggle (echo-cancelled continuous VAD + Smart Turn + automatic barge-in)
/// - Hush button (immediate stop + `face.hush`)
/// - Quiet text command field for silent typing
public struct VoiceDockView: View {
    @Bindable public var controller: NodeController
    @State private var typedCommand: String = ""

    public init(controller: NodeController) {
        self.controller = controller
    }

    private var voice: VoiceController { controller.voice }

    public var body: some View {
        VStack(spacing: 8) {
            // Live voice telemetry strip when active or loading
            if voice.mode != .off || !voice.lastHeardText.isEmpty || isLoadingOrError {
                HStack(spacing: 8) {
                    VoiceWaveformBars(level: voice.audioLevel, active: voice.state == .listening || voice.state == .speaking)
                        .frame(width: 28, height: 14)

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
                                .font(.system(size: 10, weight: .bold, design: .monospaced))
                                .foregroundStyle(EntityTheme.bg)
                                .padding(.horizontal, 8)
                                .padding(.vertical, 3.5)
                                .background(Capsule().fill(EntityTheme.amber))
                        }
                        .buttonStyle(.plain)
                        .accessibilityIdentifier("voice-hush-button")
                    }
                }
            }

            HStack(spacing: 8) {
                // Hands-free toggle
                Button {
                    Task {
                        await voice.setMode(voice.mode == .handsFree ? .off : .handsFree)
                    }
                } label: {
                    HStack(spacing: 5) {
                        Image(systemName: voice.mode == .handsFree ? "waveform.circle.fill" : "waveform")
                            .font(.system(size: 14, weight: .semibold))
                        Text("Live")
                            .font(.system(size: 11.5, weight: .bold, design: .monospaced))
                    }
                    .foregroundStyle(voice.mode == .handsFree ? EntityTheme.bg : EntityTheme.inkMuted)
                    .padding(.horizontal, 10)
                    .padding(.vertical, 9)
                    .background(RoundedRectangle(cornerRadius: 10).fill(voice.mode == .handsFree ? EntityTheme.cyan : EntityTheme.elevated))
                    .overlay(RoundedRectangle(cornerRadius: 10).stroke(voice.mode == .handsFree ? Color.clear : EntityTheme.hairline, lineWidth: 1))
                }
                .buttonStyle(.plain)
                .accessibilityIdentifier("voice-handsfree-toggle")

                // Push-to-Talk hold button
                Text(voice.isPushToTalkPressed ? "Release to send…" : "Hold to Talk")
                    .font(.system(size: 12, weight: .bold, design: .monospaced))
                    .foregroundStyle(voice.isPushToTalkPressed ? EntityTheme.bg : EntityTheme.ink)
                    .padding(.horizontal, 12)
                    .padding(.vertical, 9)
                    .background(
                        RoundedRectangle(cornerRadius: 10)
                            .fill(voice.isPushToTalkPressed ? EntityTheme.amber : EntityTheme.elevated)
                    )
                    .overlay(
                        RoundedRectangle(cornerRadius: 10)
                            .stroke(voice.mode == .pushToTalk ? EntityTheme.cyan : EntityTheme.hairline, lineWidth: 1)
                    )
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

                // Silent text command input
                TextField("Say or command…", text: $typedCommand)
                    .textFieldStyle(.plain)
                    .font(.system(size: 13))
                    .foregroundStyle(EntityTheme.ink)
                    .padding(.horizontal, 10)
                    .padding(.vertical, 8)
                    .background(RoundedRectangle(cornerRadius: 10).fill(EntityTheme.bg).overlay(RoundedRectangle(cornerRadius: 10).stroke(EntityTheme.hairline, lineWidth: 1)))
                    .onSubmit { submitText() }

                Button(action: submitText) {
                    Image(systemName: "arrow.up.circle.fill")
                        .font(.system(size: 24))
                        .foregroundStyle(typedCommand.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty ? EntityTheme.inkDim : EntityTheme.cyan)
                }
                .buttonStyle(.plain)
                .disabled(typedCommand.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
                .accessibilityIdentifier("command-send-button")
            }
        }
        .padding(.horizontal, 12)
        .padding(.vertical, 9)
        .background(EntityTheme.surface)
        .overlay(alignment: .top) { Divider().overlay(EntityTheme.hairline) }
    }

    private var isLoadingOrError: Bool {
        switch voice.state {
        case .loadingModels, .error: return true
        default: return false
        }
    }

    private var statusLine: String {
        switch voice.state {
        case .loadingModels(let s): return s
        case .error(let e): return e
        case .speaking: return "Kokoro speaking · \(voice.lastSpokenText)"
        case .transcribing: return "Parakeet transcribing…"
        case .listening:
            return voice.mode == .handsFree ? "Hands-free · Silero VAD + Smart Turn (AEC)" : "Listening (PTT)…"
        case .ready, .unloaded:
            if !voice.lastHeardText.isEmpty { return "Heard: “\(voice.lastHeardText)”" }
            return voice.modelsCachedOnDisk ? "On-device Parakeet + Kokoro cached" : "Parakeet + Kokoro ready to download (~0.86 GB)"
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
                    .frame(width: 3, height: 14 * scale)
            }
        }
    }
}
