// The face's side of the contract (docs/contracts.md, docs/face.md):
//   out (stdout): one proto::Event per line, kind "you.said"
//   in  (stdin):  a mind.said Event, {"say":…}, {"text":…}, plain text, or {"hush":true}
import Foundation

private let crockford = Array("0123456789ABCDEFGHJKMNPQRSTVWXYZ")

/// A ULID: 48-bit milliseconds + 80 random bits, Crockford base32.
public func ulid() -> String {
    let ms = UInt64(Date().timeIntervalSince1970 * 1000)
    var s = (0..<10).reversed().map { crockford[Int((ms >> (5 * UInt64($0))) & 31)] }
    s += (0..<16).map { _ in crockford[Int.random(in: 0..<32)] }
    return String(s)
}

private let isoTime: ISO8601DateFormatter = {
    let f = ISO8601DateFormatter()
    f.formatOptions = [.withInternetDateTime, .withFractionalSeconds]
    return f
}()

/// One proto::Event as a JSON line.
public func eventLine(_ kind: String, _ body: [String: Any], node: String) -> String {
    let o: [String: Any] = ["id": ulid(), "time": isoTime.string(from: Date()), "node": node, "source": "face", "kind": kind, "body": body]
    let d = try! JSONSerialization.data(withJSONObject: o, options: [.withoutEscapingSlashes])
    return String(decoding: d, as: UTF8.self)
}

public enum Inbound: Equatable, Sendable {
    case say(String)
    case hush
    case state(String)
    case chime(String)
    case reloadVoiceprint
    case enrollLast
    case speakerThreshold(Float)
    case transcribeWav(reqId: String, path: String, verify: Bool, threshold: Float?)
    case synthWav(reqId: String, text: String, outWav: String)
}

/// One stdin line → something to say, a hush, a subtle chime, live state for the talker, or voiceprint control.
public func parseInbound(_ raw: String) -> Inbound? {
    let line = raw.trimmingCharacters(in: .whitespacesAndNewlines)
    if line.isEmpty { return nil }
    guard line.first == "{" else { return .say(line) }
    guard var o = (try? JSONSerialization.jsonObject(with: Data(line.utf8))) as? [String: Any] else { return .say(line) }
    if let kind = o["kind"] as? String {  // a proto::Event
        if kind == "face.hush" { return .hush }
        if kind == "face.reload_voiceprint" { return .reloadVoiceprint }
        if kind == "face.enroll_last" { return .enrollLast }
        if kind == "face.chime" {
            let name = (o["body"] as? String) ?? ((o["body"] as? [String: Any])?["name"] as? String) ?? "think"
            return .chime(name)
        }
        if kind == "face.state" {
            if let s = o["body"] as? String { return .state(s) }
            if let b = o["body"] as? [String: Any], let s = (b["state"] ?? b["text"]) as? String { return .state(s) }
            return nil
        }
        guard ["mind.said", "say", "face.say"].contains(kind) else { return nil }
        if let s = o["body"] as? String { return s.isEmpty ? nil : .say(s) }
        o = o["body"] as? [String: Any] ?? [:]
    }
    if o["hush"] as? Bool == true { return .hush }
    if o["reload_voiceprint"] as? Bool == true { return .reloadVoiceprint }
    if o["enroll_last"] as? Bool == true { return .enrollLast }
    if let th = (o["speaker_threshold"] as? NSNumber)?.floatValue { return .speakerThreshold(th) }
    if let path = o["transcribe_wav"] as? String, !path.isEmpty {
        let reqId = (o["req_id"] as? String) ?? ulid()
        let verify = (o["verify"] as? Bool) ?? false
        let th = (o["threshold"] as? NSNumber)?.floatValue
        return .transcribeWav(reqId: reqId, path: path, verify: verify, threshold: th)
    }
    if let text = o["synth_wav"] as? String, let outWav = o["out_wav"] as? String, !outWav.isEmpty {
        let reqId = (o["req_id"] as? String) ?? ulid()
        return .synthWav(reqId: reqId, text: text, outWav: outWav)
    }
    if let c = o["chime"] as? String { return .chime(c) }
    if let s = o["state"] as? String { return .state(s) }
    for k in ["say", "text"] {
        if let s = o[k] as? String, !s.trimmingCharacters(in: .whitespaces).isEmpty { return .say(s) }
    }
    return nil
}

/// Split into natural complete sentences (no mid-sentence comma chopping — Phonon streams in 80 ms frames).
public func sentences(_ text: String) -> [String] {
    var out: [String] = []
    var cur = ""
    let chars = Array(text.trimmingCharacters(in: .whitespacesAndNewlines))
    for (i, ch) in chars.enumerated() {
        cur.append(ch)
        if ".!?…".contains(ch), i + 1 == chars.count || chars[i + 1].isWhitespace {
            let s = cur.trimmingCharacters(in: .whitespaces)
            if !s.isEmpty { out.append(s) }
            cur = ""
        }
    }
    let rest = cur.trimmingCharacters(in: .whitespaces)
    if !rest.isEmpty { out.append(rest) }
    return out
}

private let stderrLock = NSLock()
public func log(_ msg: String) {
    stderrLock.lock(); defer { stderrLock.unlock() }
    FileHandle.standardError.write(Data("face: \(msg)\n".utf8))
}

/// stdout carries events only; one writer at a time.
public final class Out {
    private let lock = NSLock()
    public init() {}
    public func write(_ line: String) {
        lock.lock(); defer { lock.unlock() }
        FileHandle.standardOutput.write(Data((line + "\n").utf8))
    }
}

public func now() -> Double { Double(DispatchTime.now().uptimeNanoseconds) / 1e9 }
