import EntityNodeKit
import SwiftUI

/// Industrial JARVIS telemetry palette: dark obsidian ground, crisp hairline geometry,
/// neutral steel when normal, color strictly earned by state/deviation (docs/vision.md §1.3).
public enum EntityTheme {
    public static let bg = Color(red: 0.035, green: 0.043, blue: 0.055)         // #090B0E
    public static let surface = Color(red: 0.067, green: 0.082, blue: 0.110)  // #11151C
    public static let elevated = Color(red: 0.094, green: 0.118, blue: 0.157) // #181E28
    public static let hairline = Color(red: 0.157, green: 0.196, blue: 0.255) // #283241

    public static let ink = Color(red: 0.90, green: 0.93, blue: 0.97)
    public static let inkMuted = Color(red: 0.52, green: 0.59, blue: 0.69)
    public static let inkDim = Color(red: 0.34, green: 0.40, blue: 0.49)

    public static let cyan = Color(red: 0.00, green: 0.85, blue: 1.00)        // working / running / voice
    public static let amber = Color(red: 1.00, green: 0.68, blue: 0.17)       // needs / waiting / ✓ gate
    public static let crimson = Color(red: 1.00, green: 0.30, blue: 0.35)     // limited / failed
    public static let emerald = Color(red: 0.17, green: 0.90, blue: 0.61)     // done / live / confirmed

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
