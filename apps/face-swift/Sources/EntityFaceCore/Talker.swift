// The talker: Apple's on-device Foundation Model writes a short acknowledgement of what was just
// heard ("Checking your calendar."), spoken if the mind is still thinking. It never answers.
// Without Apple Intelligence (or before macOS/iOS 26) there is no talker and the canned ack is used.
import Foundation

#if canImport(FoundationModels)
import FoundationModels
#endif

public protocol Talker: AnyObject {
    func ack(for heard: String) async -> String?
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
        You are the quick voice of a personal assistant. A slower mind is already working on the \
        real answer. Reply with ONE short spoken acknowledgement of 2 to 6 words that shows you \
        understood what was asked, for example "Checking your calendar." or "Looking for those photos." \
        Say what is being looked at, in the present tense ("Checking…", "Looking at…"). Never answer \
        the question, never state facts, never promise or confirm an action ("I'll…", "Done"), never \
        ask anything back, no emoji.
        """
    private var next: LanguageModelSession

    public init() {
        next = LanguageModelSession(instructions: Self.instructions)
        next.prewarm()
    }

    public func ack(for heard: String) async -> String? {
        let s = next
        next = LanguageModelSession(instructions: Self.instructions)  // fresh: no history between turns
        defer { next.prewarm() }
        do {
            let r = try await s.respond(to: heard, options: GenerationOptions(temperature: 0.2, maximumResponseTokens: 16))
            let t = r.content.trimmingCharacters(in: CharacterSet.whitespacesAndNewlines.union(CharacterSet(charactersIn: "\"")))
            let lower = t.lowercased()
            let promise = ["i'll", "i will", "done", "sure", "yes", "no,"].contains { lower.hasPrefix($0) }
            return (t.isEmpty || t.count > 60 || t.contains("?") || promise) ? nil : t
        } catch {
            log("talker: \(error)")
            return nil
        }
    }
}
#endif
