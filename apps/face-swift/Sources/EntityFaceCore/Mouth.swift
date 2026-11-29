// The mouth: Kokoro 82M (ANE v3) one sentence at a time → a sink (speakers or a WAV file).
// stop() is barge-in / hush: queued text and unplayed audio are dropped at once.
import AVFoundation
import FluidAudio
import Foundation

public let TTS_SR = 24000

/// Where speech goes. Both sinks play at real-time rate, so a barge-in cuts a file exactly where it
/// would cut the speakers.
public protocol Sink: AnyObject {
    func put(_ audio: [Float])
    func clear()
    var busy: Bool { get }
    /// Samples fully played since start (monotonic).
    var played: Int { get }
}

/// Abstraction over speech synthesis so Speaker can be unit-tested without loading Kokoro CoreML weights.
public protocol SpeechSynthesizer: AnyObject {
    func synth(_ text: String) async throws -> [Float]
}

/// A virtual speaker: consumes audio in real time and records what was "played" to a WAV.
public final class FileSink: Sink {
    private let lock = NSLock()
    private var chunks: [[Float]] = [], pos = 0
    private var written: [Float] = []
    private var playedN = 0
    public let url: URL

    public init(_ url: URL) {
        self.url = url
        Thread.detachNewThread { [weak self] in
            let n = TTS_SR / 50  // 20 ms
            var next = now()
            while let s = self {
                s.take(n)
                next += 0.02
                let wait = next - now()
                if wait > 0 { Thread.sleep(forTimeInterval: wait) }
            }
        }
    }

    private func take(_ n: Int) {
        lock.lock(); defer { lock.unlock() }
        var i = 0
        while i < n, !chunks.isEmpty {
            let c = chunks[0]
            let k = min(n - i, c.count - pos)
            written += c[pos..<pos + k]
            i += k; pos += k; playedN += k
            if pos >= c.count { chunks.removeFirst(); pos = 0 }
        }
    }

    public func put(_ audio: [Float]) { lock.lock(); chunks.append(audio); lock.unlock() }
    public func clear() { lock.lock(); chunks = []; pos = 0; lock.unlock() }
    public var busy: Bool { lock.lock(); defer { lock.unlock() }; return !chunks.isEmpty }
    public var played: Int { lock.lock(); defer { lock.unlock() }; return playedN }

    public func save() throws {
        lock.lock(); let w = written; lock.unlock()
        try writeWav(w, rate: TTS_SR, to: url)
    }
}

public func writeWav(_ samples: [Float], rate: Int, to url: URL) throws {
    let fmt = AVAudioFormat(standardFormatWithSampleRate: Double(rate), channels: 1)!
    let settings: [String: Any] = [AVFormatIDKey: kAudioFormatLinearPCM, AVSampleRateKey: rate, AVNumberOfChannelsKey: 1,
                                   AVLinearPCMBitDepthKey: 16, AVLinearPCMIsFloatKey: false, AVLinearPCMIsBigEndianKey: false]
    try? FileManager.default.removeItem(at: url)
    let f = try AVAudioFile(forWriting: url, settings: settings, commonFormat: .pcmFormatFloat32, interleaved: false)
    guard !samples.isEmpty else { return }
    let buf = AVAudioPCMBuffer(pcmFormat: fmt, frameCapacity: AVAudioFrameCount(samples.count))!
    buf.frameLength = AVAudioFrameCount(samples.count)
    samples.withUnsafeBufferPointer { buf.floatChannelData![0].update(from: $0.baseAddress!, count: samples.count) }
    try f.write(from: buf)
}

public final class Tts: SpeechSynthesizer {
    public let k: KokoroAneManager
    public let voice: String

    public init(_ k: KokoroAneManager, voice: String) { self.k = k; self.voice = voice }

    public static func load(voice: String, gpuTail: Bool = true) async throws -> Tts {
        let k = KokoroAneManager(defaultVoice: voice, directory: Models.fluid, computeUnits: gpuTail ? .aneTailGpu : .aneTailCpu, version: .v3)
        try await k.initialize(preloadVoices: [voice])
        let t = Tts(k, voice: voice)
        _ = try await t.synth("Hi.")  // warm
        return t
    }

    public func synth(_ text: String) async throws -> [Float] {
        try await k.synthesizeDetailed(text: text, voice: voice).samples
    }
}

public final class Speaker {
    private let tts: SpeechSynthesizer
    public let sink: Sink
    private let lock = NSLock()
    private var gen = 0, pending = 0, synthesizing = false
    private var marks: [(end: Int, text: String)] = []  // sentences put to the sink, by end sample
    private var cont: AsyncStream<(String, Double, Int)>.Continuation!
    public private(set) var ttfa: [Double] = []
    private var cache: [String: [Float]] = [:]
    public var onFirstAudio: ((String, Double) -> Void)?
    private var putTotal = 0

    public init(_ tts: SpeechSynthesizer, _ sink: Sink) {
        self.tts = tts; self.sink = sink
        let s = AsyncStream<(String, Double, Int)> { cont = $0 }
        Task.detached { [self] in for await item in s { await speak(item) } }
    }

    /// Synthesize short fixed phrases ("One sec.") once, so they play instantly.
    public func prepare(_ phrases: [String]) async {
        for p in phrases { cache[p] = try? await tts.synth(p) }
    }

    public func say(_ text: String) {
        lock.lock(); pending += 1; let g = gen; lock.unlock()
        cont.yield((text, now(), g))
    }

    public var speaking: Bool {
        lock.lock(); defer { lock.unlock() }
        return synthesizing || pending > 0 || sink.busy
    }

    /// Barge-in or hush. Returns whether it was speaking, and the sentences already fully played.
    @discardableResult
    public func stop() -> (was: Bool, heard: String) {
        let was = speaking
        lock.lock()
        gen += 1
        sink.clear()
        let played = sink.played
        let heard = marks.filter { $0.end <= played }.map(\.text).joined(separator: " ")
        marks = []
        putTotal = played
        lock.unlock()
        return (was, heard)
    }

    private func current(_ g: Int) -> Bool { lock.lock(); defer { lock.unlock() }; return g == gen }

    private func speak(_ item: (String, Double, Int)) async {
        let (text, t0, g) = item
        lock.lock()
        pending -= 1
        let live = g == gen
        if live {
            synthesizing = true
            if !sink.busy { marks = []; putTotal = sink.played }  // a fresh utterance
        }
        lock.unlock()
        guard live else { return }
        defer { lock.lock(); synthesizing = false; lock.unlock() }
        var first = true
        for s in (cache[text] != nil ? [text] : sentences(text)) {
            guard current(g) else { return }
            let cached = cache[s]
            var a = cached
            if a == nil {
                do { a = try await tts.synth(s) } catch { log("tts error on \"\(s.prefix(40))\": \(error)") }
            }
            guard let a, current(g) else { return }
            lock.lock()
            sink.put(a)
            putTotal += a.count
            marks.append((putTotal, s))
            lock.unlock()
            if first {
                let ms = (now() - t0) * 1000
                if cached == nil { ttfa.append(ms) }
                log(String(format: "tts first audio %.0f ms  (%@)", ms, String(s.prefix(40))))
                onFirstAudio?(s, ms)
                first = false
            }
        }
    }
}
