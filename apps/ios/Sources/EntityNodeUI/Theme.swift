import EntityNodeKit
import SwiftUI

/// Precision-instrument palette (after gob.uixninja.com): obsidian ground, alabaster ink,
/// tints instead of borders, and colour only where it is earned: sapphire = live / selected,
/// vermilion = fault / deviation, amber = waits for you. Everything normal stays neutral.
public enum EntityTheme {
    public static let bg = Color(red: 0.039, green: 0.043, blue: 0.051)        // #0A0B0D obsidian-950
    public static let surface = Color(red: 0.063, green: 0.071, blue: 0.090)   // #101217 basalt-900
    public static let elevated = Color(red: 0.086, green: 0.098, blue: 0.125)  // #161920 basalt-850
    public static let hairline = Color(red: 0.125, green: 0.141, blue: 0.176)  // #20242D basalt-750
    public static let branch = Color(red: 0.212, green: 0.235, blue: 0.282)    // #363C48

    public static let ink = Color(red: 0.933, green: 0.945, blue: 0.965)       // #EEF1F6 alabaster-100
    public static let inkMuted = Color(red: 0.557, green: 0.584, blue: 0.635)  // #8E95A2 alabaster-400
    public static let inkDim = Color(red: 0.353, green: 0.376, blue: 0.420)    // #5A606B

    public static let cyan = Color(red: 0.322, green: 0.698, blue: 1.00)       // #52B2FF sapphire: live / working / voice
    public static let ice = Color(red: 0.455, green: 0.808, blue: 1.00)        // #74CEFF
    public static let amber = Color(red: 0.96, green: 0.71, blue: 0.27)        // waits for you / ✓ gate
    public static let crimson = Color(red: 1.00, green: 0.259, blue: 0.376)    // #FF4260 vermilion: fault / deviation
    public static let emerald = Color(red: 0.43, green: 0.82, blue: 0.62)      // done / confirmed (used sparingly)
    public static let violet = Color(red: 0.65, green: 0.58, blue: 0.96)
    public static let rose = Color(red: 0.96, green: 0.45, blue: 0.71)

    /// Tints (alabaster over transparent), the way the reference draws surfaces without borders.
    public static let tintSubtle = Color.white.opacity(0.04)
    public static let tintSoft = Color.white.opacity(0.06)
    public static let tintHover = Color.white.opacity(0.08)
    public static let tintActive = Color.white.opacity(0.12)

    public static func color(forProjectState state: String) -> Color {
        switch state {
        case "needs": return amber
        case "working": return cyan
        default: return inkDim
        }
    }

    public static func hex(_ raw: String) -> Color {
        let s = raw.trimmingCharacters(in: CharacterSet(charactersIn: "# "))
        guard s.count == 6, let v = UInt64(s, radix: 16) else { return cyan }
        return Color(
            red: Double((v >> 16) & 0xFF) / 255.0,
            green: Double((v >> 8) & 0xFF) / 255.0,
            blue: Double(v & 0xFF) / 255.0
        )
    }

    public static func color(for state: ThingState) -> Color {
        switch state {
        case .idle: return inkMuted
        case .working: return cyan
        case .needs: return amber
        case .done: return emerald
        }
    }

    public static func color(for status: SessionStatus, failed: Bool = false) -> Color {
        if failed { return crimson }
        switch status {
        case .running: return cyan
        case .waiting: return amber
        case .limited: return crimson
        case .done: return inkDim
        }
    }

    public static func glyph(for status: SessionStatus, failed: Bool = false) -> String {
        if failed { return "✕" }
        switch status {
        case .running: return "▶"
        case .waiting: return "◆"
        case .limited: return "■"
        case .done: return "·"
        }
    }

    public static func engineColor(_ engine: String) -> Color {
        switch engine.lowercased() {
        case "claude": return Color(red: 0.89, green: 0.56, blue: 0.36)
        case "codex": return Color(red: 0.45, green: 0.82, blue: 0.68)
        case "gemini", "antigravity", "agy": return Color(red: 0.44, green: 0.68, blue: 1.00)
        case "cursor": return Color(red: 0.72, green: 0.58, blue: 0.96)
        default: return inkMuted
        }
    }

    public static func relativeAge(from date: Date?, now: Date = Date()) -> String {
        guard let date else { return "—" }
        let sec = Int(max(0, now.timeIntervalSince(date)))
        if sec < 60 { return "\(sec)s" }
        let min = sec / 60
        if min < 60 { return "\(min)m" }
        let hr = min / 60
        if hr < 48 { return "\(hr)h" }
        return "\(hr / 24)d"
    }

    public static func countdown(until date: Date?, now: Date = Date()) -> String? {
        guard let date else { return nil }
        let sec = Int(date.timeIntervalSince(now))
        if sec <= 0 { return "resetting" }
        let hr = sec / 3600
        let min = (sec % 3600) / 60
        if hr > 0 { return "resets in \(hr)h \(min)m" }
        return "resets in \(max(1, min))m"
    }

    public static func formatTokens(_ n: UInt64) -> String {
        if n >= 1_000_000 { return String(format: "%.1fM", Double(n) / 1_000_000) }
        if n >= 1_000 { return String(format: "%.1fk", Double(n) / 1_000) }
        return "\(n)"
    }
}
