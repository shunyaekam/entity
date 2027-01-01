import EntityNodeKit
import SwiftUI

/// Fluid, generative, zero-overlap Home surface:
/// - Empty scene: Living Presence orb + crisp caption.
/// - Hero `view` (3D model / interactive visualization / micro-app): automatically gets a large
///   interactive stage (360-480pt) with direct unobstructed touch/drag inside the WebView.
/// - Companion cards (`node`, `person`, `message`, `photo`, `doc`, `note`, `code`): clean adaptive
///   Bento grid with ZERO overlap, ZERO competing drag gestures stealing taps from TextFields/Buttons.
public struct SceneCanvasView: View {
    @Bindable public var controller: NodeController
    @State private var expandedIds: Set<String> = []

    public init(controller: NodeController) {
        self.controller = controller
    }

    private var scene: EntityNodeKit.Scene { controller.scene }

    private var hasNeeds: Bool {
        scene.things.contains { $0.state == .needs }
    }

    private var isVoiceActive: Bool {
        controller.voice.state == .listening || controller.voice.state == .speaking || controller.voice.state == .transcribing
    }

    private var primaryAccent: Color {
        if controller.isThinking || isVoiceActive { return EntityTheme.cyan }
        if hasNeeds { return EntityTheme.amber }
        return controller.connectionState.isConnected ? EntityTheme.cyan : EntityTheme.inkMuted
    }

    private var visibleThings: [SceneThing] {
        scene.things.filter { ($0.z ?? 0) > TouchKernel.farZ }
    }

    private var heroViews: [SceneThing] {
        visibleThings.filter { $0.kind.lowercased() == "view" }
    }

    private var companionThings: [SceneThing] {
        visibleThings.filter { $0.kind.lowercased() != "view" }
    }

    public var body: some View {
        ZStack {
            AmbientPresenceField(
                accent: primaryAccent,
                energetic: controller.isThinking || isVoiceActive
            )

            if visibleThings.isEmpty {
                livingPresenceSurface
            } else {
                GeometryReader { geo in
                    let isWide = geo.size.width >= 720
                    let heroHeight: CGFloat = isWide ? min(480, max(340, geo.size.height * 0.50)) : min(340, max(240, geo.size.height * 0.40))

                    ScrollView {
                        VStack(spacing: 16) {
                            // Crisp top caption / thinking status header
                            if let header = activeHeaderCaption {
                                HStack(spacing: 8) {
                                    if controller.isThinking {
                                        Circle()
                                            .fill(EntityTheme.cyan)
                                            .frame(width: 7, height: 7)
                                            .shadow(color: EntityTheme.cyan, radius: 6)
                                    }
                                    Text(header)
                                        .font(.system(size: 14.5, weight: .medium))
                                        .foregroundStyle(controller.isThinking ? EntityTheme.cyan : EntityTheme.ink.opacity(0.92))
                                        .multilineTextAlignment(.center)
                                }
                                .padding(.horizontal, 14)
                                .padding(.vertical, 7)
                                .background(
                                    Capsule()
                                        .fill(EntityTheme.surface.opacity(0.75))
                                        .overlay(Capsule().stroke(EntityTheme.hairline.opacity(0.5), lineWidth: 0.75))
                                )
                            }

                            // 1. Hero Generative Views (interactive 3D / Canvas / SVG micro-apps)
                            ForEach(heroViews) { viewThing in
                                let isExpanded = expandedIds.contains(viewThing.id) || viewThing.open == true
                                ThingFormView(
                                    thing: viewThing,
                                    isFocused: true,
                                    isDimmed: false,
                                    stackCount: 0,
                                    fillWidth: true,
                                    customViewHeight: isExpanded ? heroHeight + 120 : heroHeight,
                                    fetchBlob: { [controller] hash, thumb in
                                        await controller.fetchBlob(hash: hash, thumb: thumb)
                                    },
                                    onHeaderTap: {
                                        withAnimation(.spring(response: 0.25, dampingFraction: 0.85)) {
                                            toggleExpanded(viewThing.id)
                                        }
                                    },
                                    onAskCard: { [controller] question in
                                        Task { await controller.askAboutCard(viewThing, question: question) }
                                    }
                                )
                            }

                            // 2. Adaptive Bento Grid for all companion cards (zero overlap, instant taps!)
                            if !companionThings.isEmpty {
                                let cols = [GridItem(.adaptive(minimum: isWide ? 280 : 250, maximum: 540), spacing: 14, alignment: .top)]
                                LazyVGrid(columns: cols, spacing: 14) {
                                    ForEach(companionThings) { thing in
                                        let isOpen = expandedIds.contains(thing.id)
                                            || thing.open == true
                                            || thing.state == .needs
                                            || thing.kind.lowercased() == "message"
                                            || thing.kind.lowercased() == "photo"
                                        ThingFormView(
                                            thing: thing,
                                            isFocused: isOpen,
                                            isDimmed: false,
                                            stackCount: 0,
                                            fillWidth: true,
                                            fetchBlob: { [controller] hash, thumb in
                                                await controller.fetchBlob(hash: hash, thumb: thumb)
                                            },
                                            onHeaderTap: {
                                                withAnimation(.spring(response: 0.22, dampingFraction: 0.88)) {
                                                    toggleExpanded(thing.id)
                                                }
                                            },
                                            onAskCard: { [controller] question in
                                                Task { await controller.askAboutCard(thing, question: question) }
                                            },
                                            onSendDraft: { [controller] original, edited in
                                                Task { await controller.sendEditedDraft(thingId: thing.id, original: original, edited: edited) }
                                            }
                                        )
                                    }
                                }
                            }

                            // 3. Explicit Outward Action ✓ Gate Bar (inline at bottom of content, never collides with dock)
                            if !scene.choices.isEmpty {
                                OutwardGateBar(choices: scene.choices) { choice in
                                    Task { await controller.choose(id: choice.id) }
                                }
                                .padding(.top, 4)
                            }
                        }
                        .frame(maxWidth: 1120)
                        .padding(.horizontal, isWide ? 24 : 14)
                        .padding(.top, 64)
                        .padding(.bottom, 118)
                        .frame(maxWidth: .infinity)
                    }
                    .scrollDismissesKeyboard(.interactively)
                }
            }
        }
    }

    private func toggleExpanded(_ id: String) {
        if expandedIds.contains(id) {
            expandedIds.remove(id)
        } else {
            expandedIds.insert(id)
        }
    }

    private var activeHeaderCaption: String? {
        if controller.isThinking, let cue = controller.voice.thinkingCue, !cue.isEmpty {
            return cue
        }
        if let cap = scene.caption, !cap.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
            return cap
        }
        if controller.isThinking { return "Thinking…" }
        return nil
    }

    // MARK: - Living Presence Empty Surface

    private var headlineCaption: String? {
        if let cap = scene.caption, !cap.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
            return cap
        }
        if let spoken = controller.lastSpokenReply, !spoken.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
            return spoken
        }
        return nil
    }

    private var livingPresenceSurface: some View {
        VStack(spacing: 24) {
            Spacer()

            PresenceCoreView(
                accent: primaryAccent,
                isThinking: controller.isThinking,
                isVoiceActive: isVoiceActive,
                voice: controller.voice,
                isConnected: controller.connectionState.isConnected
            )
            .frame(width: 156, height: 156)
            .onTapGesture {
                if controller.voice.state == .speaking {
                    controller.voice.hush(notifyCore: true)
                }
            }

            VStack(spacing: 10) {
                if let caption = headlineCaption {
                    Text(caption)
                        .font(.system(size: 16, weight: .medium))
                        .foregroundStyle(EntityTheme.ink.opacity(0.94))
                        .multilineTextAlignment(.center)
                        .lineSpacing(3)
                        .lineLimit(4)
                        .frame(maxWidth: 440)
                        .padding(.horizontal, 28)
                } else if !controller.connectionState.isConnected {
                    Text("Offline")
                        .font(.system(size: 11.5, weight: .medium, design: .monospaced))
                        .foregroundStyle(EntityTheme.inkMuted)
                }
            }

            Spacer()
            Spacer()
        }
        .padding(.bottom, 76)
    }
}

// MARK: - Ambient Presence Field & Living Core

private struct AmbientPresenceField: View {
    let accent: Color
    let energetic: Bool

    var body: some View {
        ZStack {
            EntityTheme.bg.ignoresSafeArea()
            RadialGradient(
                colors: [
                    accent.opacity(energetic ? 0.14 : 0.06),
                    accent.opacity(energetic ? 0.05 : 0.015),
                    .clear
                ],
                center: .init(x: 0.5, y: 0.44),
                startRadius: 24,
                endRadius: 420
            )
            .ignoresSafeArea()
            .animation(.easeInOut(duration: 0.6), value: energetic)
        }
        .allowsHitTesting(false)
    }
}

private struct PresenceCoreView: View {
    let accent: Color
    let isThinking: Bool
    let isVoiceActive: Bool
    let voice: VoiceController
    let isConnected: Bool

    var body: some View {
        let level = CGFloat(voice.audioLevel)
        let active = isThinking || isVoiceActive
        ZStack {
            Circle()
                .fill(
                    RadialGradient(
                        colors: [accent.opacity(active ? 0.28 : 0.14), accent.opacity(0.03), .clear],
                        center: .center,
                        startRadius: 10,
                        endRadius: 82
                    )
                )
                .scaleEffect(1.0 + level * 0.35 + (active ? 0.08 : 0))

            Circle()
                .stroke(accent.opacity(active ? 0.42 : 0.16), lineWidth: 1.0)
                .frame(width: 96, height: 96)
                .scaleEffect(1.0 + level * 0.22)

            Circle()
                .fill(
                    RadialGradient(
                        colors: [Color.white.opacity(0.42), accent.opacity(isConnected ? 0.72 : 0.28), EntityTheme.surface],
                        center: .init(x: 0.35, y: 0.30),
                        startRadius: 4,
                        endRadius: 42
                    )
                )
                .frame(width: 62, height: 62)
                .shadow(color: accent.opacity(active ? 0.55 : 0.25), radius: active ? 24 : 14)
        }
        .animation(.easeOut(duration: 0.14), value: level)
        .animation(.easeInOut(duration: 0.45), value: active)
    }
}
