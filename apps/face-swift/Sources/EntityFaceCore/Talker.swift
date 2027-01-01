// The talker: Apple's on-device Foundation Model writes a short acknowledgement of what was just
// heard ("Checking your calendar."), spoken if the mind is still thinking. It never answers.
// Without Apple Intelligence (or before macOS/iOS 26) there is no talker and the canned ack is used.
import Foundation

#if canImport(FoundationModels)
import FoundationModels
#endif

public protocol Talker: AnyObject {
    func ack(for heard: String) async -> String?
    func setState(_ summary: String)
}

public extension Talker {
    func setState(_ summary: String) {}
}

public func makeTalker() -> Talker? {
    #if canImport(FoundationModels)
    if #available(macOS 26.0, iOS 26.0, *) {
        switch SystemLanguageModel.default.availability {
        case .available:
            return AppleTalker()
        case .unavailable(let why):
            log("talker off: Foundation Models unavailable (\(why))")
            return nil
        }
    }
    #endif
    log("talker off: needs macOS/iOS 26 with Apple Intelligence")
    return nil
}

#if canImport(FoundationModels)
@available(macOS 26.0, iOS 26.0, *)
public final class AppleTalker: Talker {
    public static let instructions = """
        You are the quick reflex voice of a personal chief-of-staff assistant. A deeper mind is \
        already working on the real answer. If the user clearly asked to check, message, steer, \
        or look up something, reply with ONE short 2 to 5 word present-participle reflex starting \
        with Checking, Looking, Pulling, Asking, Messaging, or Starting (for example "Checking \
        that now." or "Looking it up."). If the user only greeted you, made small talk, or said \
        something short/unclear, reply with exactly NONE. NEVER invent or mention any project or \
        thread name the user did not speak. NEVER state facts, status, or ask a question. No emoji.
        """
    private var next: LanguageModelSession
    private let stateLock = NSLock()
    private var liveState = ""

    public init() {
        next = LanguageModelSession(instructions: Self.instructions)
        next.prewarm()
    }

    public func setState(_ summary: String) {
        stateLock.lock()
        liveState = String(summary.prefix(1200))
        stateLock.unlock()
    }

    public func ack(for heard: String) async -> String? {
        let words = heard.lowercased()
            .components(separatedBy: CharacterSet.alphanumerics.inverted)
            .filter { !$0.isEmpty }
        // Skip reflex filler for short utterances, greetings, or quick checks
        if words.count < 4 { return nil }
        let greetingLead = Set(["hi", "hey", "hello", "yo", "sup", "ok", "okay", "yeah", "yep", "nope"])
        if words.count <= 5 && greetingLead.contains(words[0]) && !words.contains(where: { ["status", "running", "check", "tell", "send", "start", "thread", "project"].contains($0) }) {
            return nil
        }

        let s = next
        next = LanguageModelSession(instructions: Self.instructions)  // fresh: no history between turns
        defer { next.prewarm() }
        stateLock.lock()
        let st = liveState
        stateLock.unlock()
        let prompt = st.isEmpty ? "User said: \(heard)" : "Active workspace names (ONLY use if the user named one):\n\(st)\n\nUser said: \(heard)"
        do {
            let r = try await s.respond(to: prompt, options: GenerationOptions(temperature: 0.0, maximumResponseTokens: 12))
            let t = r.content.trimmingCharacters(in: CharacterSet.whitespacesAndNewlines.union(CharacterSet(charactersIn: "\"")))
            let lower = t.lowercased()
            if lower == "none" || lower.isEmpty { return nil }
            let allowed = ["checking", "looking", "pulling", "asking", "messaging", "starting", "opening", "reading", "sending", "updating", "steering"]
            let okStart = allowed.contains { lower.hasPrefix($0) }
            if !okStart || t.count > 48 || t.contains("?") { return nil }
            // Guard against hallucinating an unmentioned proper noun from workspace state
            let heardSet = Set(words)
            let tokens = t.components(separatedBy: CharacterSet.alphanumerics.inverted).filter { !$0.isEmpty }
            for (idx, tok) in tokens.enumerated() where idx > 0 {
                let isProper = tok.first?.isUppercase == true && tok.count >= 3
                if isProper && !heardSet.contains(tok.lowercased()) {
                    return nil
                }
            }
            return t
        } catch {
            log("talker: \(error)")
            return nil
        }
    }
}
#endif
