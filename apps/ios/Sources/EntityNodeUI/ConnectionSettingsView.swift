import EntityNodeKit
import SwiftUI

/// Node identity, bridge transport configuration (Direct WebSocket now, iroh wire seam ready),
/// on-device voice model management, and local notification settings.
public struct ConnectionSettingsView: View {
    @Bindable public var controller: NodeController
    @Environment(\.dismiss) private var dismiss

    @State private var nodeName: String = ""
    @State private var bridgeURL: String = ""
    @State private var bridgeToken: String = ""
    @State private var transportKind: TransportKind = .directWebSocket
    @State private var irohTicket: String = ""
    @State private var notifStatus: String = "Local notifications enabled for needs-you"

    public init(controller: NodeController) {
        self.controller = controller
    }

    public var body: some View {
        NavigationStack {
            ScrollView {
                VStack(alignment: .leading, spacing: 16) {
                    sectionCard("NODE IDENTITY") {
                        labeledField("Node Name ([A-Za-z0-9_-])", text: $nodeName, placeholder: "ipad-pro")
                        HStack {
                            Text("Ed25519 Key (iroh-ready)")
                                .font(.system(size: 11.5))
                                .foregroundStyle(EntityTheme.inkMuted)
                            Spacer()
                            Text(controller.identity.shortKey)
                                .font(.system(size: 11.5, weight: .semibold, design: .monospaced))
                                .foregroundStyle(EntityTheme.cyan)
                        }
                    }

                    sectionCard("CORE TRANSPORT") {
                        Picker("Transport", selection: $transportKind) {
                            Text("Direct Bridge (WS)").tag(TransportKind.directWebSocket)
                            Text("iroh Wire (Upcoming)").tag(TransportKind.irohWire)
                        }
                        .labelsHidden()
                        .pickerStyle(.segmented)

                        if transportKind == .directWebSocket {
                            labeledField("Bridge URL (Tailscale wss://, LAN, or SSH tunnel)", text: $bridgeURL, placeholder: "wss://backdesk.tailnet.ts.net")
                            secureField("Bridge Token (optional; matches secrets/bridge_token)", text: $bridgeToken, placeholder: "bearer token")
                            Text("Tip: Use `tailscale serve` (`wss://…`) with a bearer token for remote phone access, or `ws://127.0.0.1:7878` over SSH tunnel.")
                                .font(.system(size: 11))
                                .foregroundStyle(EntityTheme.inkDim)
                        } else {
                            labeledField("iroh Pairing Ticket (`entity-wire pair`)", text: $irohTicket, placeholder: "node1…")
                            Text("Transport runs behind the `NodeTransport` protocol. Linking the `crates/wire` UniFFI XCFramework swaps directly in here with zero UI changes.")
                                .font(.system(size: 11))
                                .foregroundStyle(EntityTheme.amber)
                        }

                        Button {
                            Task {
                                await controller.updateIdentityAndReconnect(
                                    name: nodeName,
                                    bridgeURL: bridgeURL,
                                    bridgeToken: bridgeToken.isEmpty ? nil : bridgeToken,
                                    transportKind: transportKind,
                                    irohTicket: irohTicket.isEmpty ? nil : irohTicket
                                )
                                dismiss()
                            }
                        } label: {
                            Text("Save & Connect")
                                .font(.system(size: 13, weight: .bold, design: .monospaced))
                                .foregroundStyle(EntityTheme.bg)
                                .frame(maxWidth: .infinity)
                                .padding(.vertical, 10)
                                .background(RoundedRectangle(cornerRadius: 9).fill(EntityTheme.cyan))
                        }
                        .buttonStyle(.plain)
                    }

                    sectionCard("VOICE PIPELINE (ON-DEVICE ANE)") {
                        HStack {
                            VStack(alignment: .leading, spacing: 2) {
                                Text("Apple ANE Streaming STT · Gradium Phonon-31M TTS")
                                    .font(.system(size: 12, weight: .semibold))
                                    .foregroundStyle(EntityTheme.ink)
                                Text("\(controller.voice.state.label) · \(controller.voice.ttsEngineStatus)")
                                    .font(.system(size: 11, design: .monospaced))
                                    .foregroundStyle(EntityTheme.inkMuted)
                            }
                            Spacer()
                            Button("Warm TTS") {
                                Task { await controller.voice.loadModels() }
                            }
                            .font(.system(size: 11.5, weight: .bold, design: .monospaced))
                            .foregroundStyle(EntityTheme.bg)
                            .padding(.horizontal, 10)
                            .padding(.vertical, 6)
                            .background(RoundedRectangle(cornerRadius: 8).fill(EntityTheme.cyan))
                            .buttonStyle(.plain)
                        }

                        Picker("Voice", selection: Binding(
                            get: { controller.voice.voiceName },
                            set: { controller.voice.voiceName = $0 }
                        )) {
                            Text("Zoey (US)").tag("en_us_Zoey")
                            Text("Easton (US)").tag("en_us_Easton")
                            Text("Maeve (UK)").tag("en_gb_Maeve")
                            Text("Default").tag("default")
                        }
                        .pickerStyle(.segmented)

                        Toggle("Speak replies (Phonon-31M neural)", isOn: Binding(
                            get: { controller.voice.speakReplies },
                            set: { controller.voice.speakReplies = $0 }
                        ))
                        .font(.system(size: 12.5))
                        .foregroundStyle(EntityTheme.ink)
                        .tint(EntityTheme.cyan)

                        Text("Cache: \(controller.voice.cacheDirectoryPath)")
                            .font(.system(size: 10, design: .monospaced))
                            .foregroundStyle(EntityTheme.inkDim)
                    }

                    sectionCard("NOTIFICATIONS (NEEDS YOU)") {
                        Toggle("Local notifications (needs / waiting / limited / failed)", isOn: Binding(
                            get: { controller.notifier.enabled },
                            set: { controller.notifier.enabled = $0 }
                        ))
                        .font(.system(size: 12.5))
                        .foregroundStyle(EntityTheme.ink)
                        .tint(EntityTheme.amber)

                        HStack {
                            Text(notifStatus)
                                .font(.system(size: 11))
                                .foregroundStyle(EntityTheme.inkMuted)
                            Spacer()
                            Button("Authorize") {
                                Task {
                                    let ok = await controller.notifier.requestPermission()
                                    notifStatus = ok ? "Authorized (local; APNs later)" : "Not authorized"
                                }
                            }
                            .font(.system(size: 11, weight: .bold, design: .monospaced))
                            .foregroundStyle(EntityTheme.amber)
                            .buttonStyle(.plain)
                        }
                    }
                }
                .padding(16)
            }
            .background(EntityTheme.bg)
            .navigationTitle("Entity Node")
            #if os(iOS)
            .navigationBarTitleDisplayMode(.inline)
            #endif
            .toolbar {
                ToolbarItem(placement: .confirmationAction) {
                    Button("Done") { dismiss() }
                }
            }
        }
        .onAppear {
            nodeName = controller.identity.name
            bridgeURL = controller.identity.bridgeURL
            bridgeToken = controller.identity.bridgeToken ?? ""
            transportKind = controller.transportKind
            irohTicket = controller.identity.irohTicket ?? ""
        }
    }

    private func sectionCard<Content: View>(_ title: String, @ViewBuilder content: () -> Content) -> some View {
        VStack(alignment: .leading, spacing: 10) {
            Text(title)
                .font(.system(size: 10, weight: .bold, design: .monospaced))
                .foregroundStyle(EntityTheme.inkDim)
            VStack(alignment: .leading, spacing: 10) {
                content()
            }
            .padding(12)
            .background(RoundedRectangle(cornerRadius: 11).fill(EntityTheme.surface).overlay(RoundedRectangle(cornerRadius: 11).stroke(EntityTheme.hairline, lineWidth: 1)))
        }
    }

    private func labeledField(_ label: String, text: Binding<String>, placeholder: String) -> some View {
        VStack(alignment: .leading, spacing: 4) {
            Text(label)
                .font(.system(size: 11))
                .foregroundStyle(EntityTheme.inkMuted)
            TextField(placeholder, text: text)
                .textFieldStyle(.plain)
                .font(.system(size: 13, design: .monospaced))
                .foregroundStyle(EntityTheme.ink)
                .padding(9)
                .background(RoundedRectangle(cornerRadius: 8).fill(EntityTheme.elevated).overlay(RoundedRectangle(cornerRadius: 8).stroke(EntityTheme.hairline, lineWidth: 1)))
                #if os(iOS)
                .textInputAutocapitalization(.never)
                .autocorrectionDisabled()
                #endif
        }
    }

    private func secureField(_ label: String, text: Binding<String>, placeholder: String) -> some View {
        VStack(alignment: .leading, spacing: 4) {
            Text(label)
                .font(.system(size: 11))
                .foregroundStyle(EntityTheme.inkMuted)
            SecureField(placeholder, text: text)
                .textFieldStyle(.plain)
                .font(.system(size: 13, design: .monospaced))
                .foregroundStyle(EntityTheme.ink)
                .padding(9)
                .background(RoundedRectangle(cornerRadius: 8).fill(EntityTheme.elevated).overlay(RoundedRectangle(cornerRadius: 8).stroke(EntityTheme.hairline, lineWidth: 1)))
                #if os(iOS)
                .textInputAutocapitalization(.never)
                .autocorrectionDisabled()
                #endif
        }
    }
}
