import EntityNodeKit
import SwiftUI

/// Explicit ✓ gate for outward commitments (`docs/vision.md §1.3`, `docs/interaction.md`).
/// Outward choices (accept, approve, send, reply, publish, spend, build) arm first and require a
/// deliberate second ✓ confirm tap — a canvas gesture alone can NEVER trigger an outward action.
public struct OutwardGateBar: View {
    public let choices: [Choice]
    public let onChoose: (Choice) -> Void

    @State private var armedChoiceId: String? = nil

    public init(choices: [Choice], onChoose: @escaping (Choice) -> Void) {
        self.choices = choices
        self.onChoose = onChoose
    }

    public var body: some View {
        if choices.isEmpty { EmptyView() } else {
            VStack(alignment: .leading, spacing: 8) {
                if let armedId = armedChoiceId, let armed = choices.first(where: { $0.id == armedId }) {
                    HStack(spacing: 10) {
                        Image(systemName: "checkmark.shield.fill")
                            .foregroundStyle(EntityTheme.amber)
                        VStack(alignment: .leading, spacing: 1) {
                            Text("OUTWARD ACTION GATE")
                                .font(.system(size: 9.5, weight: .bold, design: .monospaced))
                                .foregroundStyle(EntityTheme.amber)
                            Text("Confirm “\(armed.label)”?")
                                .font(.system(size: 13, weight: .semibold))
                                .foregroundStyle(EntityTheme.ink)
                        }
                        Spacer()
                        Button {
                            armedChoiceId = nil
                        } label: {
                            Text("Cancel")
                                .font(.system(size: 12, weight: .medium))
                                .foregroundStyle(EntityTheme.inkMuted)
                                .padding(.horizontal, 10)
                                .padding(.vertical, 7)
                                .background(RoundedRectangle(cornerRadius: 8).fill(EntityTheme.elevated))
                        }
                        .buttonStyle(.plain)

                        Button {
                            armedChoiceId = nil
                            onChoose(armed)
                        } label: {
                            HStack(spacing: 5) {
                                Image(systemName: "checkmark")
                                    .font(.system(size: 12, weight: .bold))
                                Text("Confirm ✓")
                                    .font(.system(size: 12.5, weight: .bold))
                            }
                            .foregroundStyle(EntityTheme.bg)
                            .padding(.horizontal, 14)
                            .padding(.vertical, 7)
                            .background(RoundedRectangle(cornerRadius: 8).fill(EntityTheme.emerald))
                        }
                        .buttonStyle(.plain)
                        .accessibilityIdentifier("outward-gate-confirm")
                    }
                    .padding(10)
                    .background(
                        RoundedRectangle(cornerRadius: 12)
                            .fill(EntityTheme.surface)
                            .overlay(RoundedRectangle(cornerRadius: 12).stroke(EntityTheme.amber, lineWidth: 1.5))
                    )
                }

                ScrollView(.horizontal, showsIndicators: false) {
                    HStack(spacing: 10) {
                        ForEach(choices) { c in
                            choiceButton(c)
                        }
                    }
                }
            }
        }
    }

    @ViewBuilder
    private func choiceButton(_ c: Choice) -> some View {
        let outward = c.requiresOutwardGate
        let isArmed = armedChoiceId == c.id
        Button {
            if outward {
                armedChoiceId = isArmed ? nil : c.id
            } else {
                armedChoiceId = nil
                onChoose(c)
            }
        } label: {
            HStack(spacing: 6) {
                Text(glyph(for: c))
                    .font(.system(size: 13, weight: .bold, design: .monospaced))
                Text(c.label)
                    .font(.system(size: 13, weight: .semibold))
                if outward {
                    Text("GATE")
                        .font(.system(size: 8.5, weight: .bold, design: .monospaced))
                        .padding(.horizontal, 4)
                        .padding(.vertical, 1.5)
                        .background(Capsule().fill(EntityTheme.bg.opacity(0.22)))
                }
            }
            .foregroundStyle(outward ? EntityTheme.bg : EntityTheme.ink)
            .padding(.horizontal, 14)
            .padding(.vertical, 9)
            .background(
                RoundedRectangle(cornerRadius: 10, style: .continuous)
                    .fill(outward ? (isArmed ? EntityTheme.emerald : EntityTheme.amber) : EntityTheme.elevated)
            )
            .overlay(
                RoundedRectangle(cornerRadius: 10, style: .continuous)
                    .stroke(outward ? Color.clear : EntityTheme.hairline, lineWidth: 1)
            )
        }
        .buttonStyle(.plain)
        .accessibilityIdentifier("scene-choice-\(c.id)")
    }

    private func glyph(for c: Choice) -> String {
        switch c.icon {
        case "yes": return "✓"
        case "no": return "✕"
        case "talk": return "~"
        case "next": return "→"
        default: return c.requiresOutwardGate ? "✓" : "→"
        }
    }
}
