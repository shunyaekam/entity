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

/// Ultra-fast streaming neural TTS powered by Gradium Phonon-31M (31M params, Apache-2.0)
/// via FluidAudio's CoreML ANE `MLState` + fp32 Mimi pipeline.
/// Streams 24 kHz Float32 audio in 80 ms frames (~3.25 ms compute per 80 ms frame, ~25 ms TTFA).
@available(macOS 15.0, iOS 18.0, *)
public final class FastStreamingTts: SpeechSynthesizer {
    public static let defaultVoice = "en_us_Zoey"
    public static let cachedVoices = ["en_us_Zoey", "en_us_Easton", "en_gb_Maeve", "default"]

    public let manager: PocketTtsSmallManager
    public let voice: String

    public init(_ manager: PocketTtsSmallManager, voice: String) {
        self.manager = manager
        self.voice = voice
    }

    public static func load(voice: String = defaultVoice) async throws -> FastStreamingTts {
        let resolved = cachedVoices.contains(voice) ? voice : defaultVoice
        let manager = PocketTtsSmallManager(
            model: .phonon31m,
            defaultVoice: resolved,
            computeUnits: .cpuAndNeuralEngine,
            mimiPrecision: .fp32
        )
        try await manager.initialize(directory: Models.fluid)
        let tts = FastStreamingTts(manager, voice: resolved)
        // Warm ANE graph + KV snapshot with a single short token so first reply starts immediately.
        let warm = try await manager.synthesizeStreaming(text: "Hi.", voice: resolved)
        for try await _ in warm {}
        return tts
    }

    /// Stream 24 kHz mono Float32 PCM frames (80 ms / 1920 samples each) as they are generated.
    public func stream(_ text: String, voice overrideVoice: String? = nil) async throws -> AsyncThrowingStream<[Float], Error> {
        let chosen = overrideVoice.flatMap { Self.cachedVoices.contains($0) ? $0 : nil } ?? voice
        let upstream = try await manager.synthesizeStreaming(text: text, voice: chosen)
        return AsyncThrowingStream { continuation in
            let task = Task {
                do {
                    for try await frame in upstream {
                        if Task.isCancelled { break }
                        if !frame.samples.isEmpty {
                            continuation.yield(frame.samples)
                        }
                    }
                    continuation.finish()
                } catch {
                    continuation.finish(throwing: error)
                }
            }
            continuation.onTermination = { _ in
                task.cancel()
            }
        }
    }

    public func synth(_ text: String) async throws -> [Float] {
        try await manager.synthesizeSamples(text: text, voice: voice, deEss: true)
    }
}

public struct WordTiming {
    public let word: String
    public let startMs: Int
    public let endMs: Int
}

/// Super-fast (<1ms) acoustic energy + silence-valley word aligner on 24 kHz PCM.
/// Anchors speech onset/offset and internal clause pauses to real acoustic valleys,
/// then warps intra-clause word spans by cumulative speech energy (vowel nuclei).
public func alignWordsToPcm(text: String, samples: [Float], sampleRate: Int = TTS_SR) -> [WordTiming] {
    let words = text.split(whereSeparator: { $0.isWhitespace }).map(String.init)
    guard !words.isEmpty else { return [] }
    let totalMs = max(1, Int(Double(samples.count) * 1000.0 / Double(max(1, sampleRate))))
    let hop = max(1, sampleRate / 100)  // 10 ms per frame
    let nFrames = samples.count / hop
    if nFrames < 4 {
        let step = max(1, totalMs / words.count)
        return words.enumerated().map { i, w in
            WordTiming(word: w, startMs: i * step, endMs: i == words.count - 1 ? totalMs : (i + 1) * step)
        }
    }

    // 1. 10ms RMS energy envelope
    var rms = [Float](repeating: 0, count: nFrames)
    var peakRms: Float = 0
    samples.withUnsafeBufferPointer { buf in
        guard let base = buf.baseAddress else { return }
        for f in 0..<nFrames {
            let off = f * hop
            var sum: Float = 0
            for j in 0..<hop {
                let s = base[off + j]
                sum += s * s
            }
            let r = sqrtf(sum / Float(hop))
            rms[f] = r
            if r > peakRms { peakRms = r }
        }
    }

    // 2. Exact speech onset & offset
    let speechThr = max(Float(0.012), peakRms * 0.08)
    var firstSpeech = 0
    while firstSpeech < nFrames && rms[firstSpeech] < speechThr { firstSpeech += 1 }
    var lastSpeech = nFrames - 1
    while lastSpeech > firstSpeech && rms[lastSpeech] < speechThr { lastSpeech -= 1 }
    if firstSpeech >= lastSpeech {
        firstSpeech = 0
        lastSpeech = nFrames - 1
    }
    let startFrame = max(0, firstSpeech - 1)             // 10ms plosive lead-in
    let endFrame = min(nFrames - 1, lastSpeech + 3)      // 30ms release tail

    // 3. Phonetic/syllable duration weights + clause punctuation flags
    let vowels = Set<Character>(["a", "e", "i", "o", "u", "y"])
    var weights = [Double](repeating: 1.0, count: words.count)
    var isClauseEnd = [Bool](repeating: false, count: words.count)
    for (i, w) in words.enumerated() {
        let lower = w.lowercased()
        var syl = 0
        var letters = 0
        var prevVowel = false
        for ch in lower {
            if ch.isLetter || ch.isNumber {
                letters += 1
                let isV = vowels.contains(ch)
                if isV && !prevVowel { syl += 1 }
                prevVowel = isV
            } else {
                prevVowel = false
            }
        }
        weights[i] = max(1.6, Double(max(1, syl)) * 2.2 + Double(letters) * 0.42)
        if let last = w.last, i < words.count - 1, ",;:—–-.!?".contains(last) {
            isClauseEnd[i] = true
        }
    }

    // 4. Detect internal silence valleys (>= 50ms below valleyThr)
    let valleyThr = max(Float(0.010), peakRms * 0.065)
    var valleys: [(centerFrame: Int, len: Int)] = []
    var f = startFrame + 3
    while f < endFrame - 3 {
        if rms[f] < valleyThr {
            let vStart = f
            while f < endFrame - 3 && rms[f] < valleyThr { f += 1 }
            let vLen = f - vStart
            if vLen >= 5 {
                valleys.append((centerFrame: (vStart + f) / 2, len: vLen))
            }
        } else {
            f += 1
        }
    }

    // 5. Anchor clause-punctuation boundaries to nearest real acoustic silence valley
    let totalW = weights.reduce(0, +)
    var cumW = [Double](repeating: 0, count: words.count + 1)
    for i in 0..<words.count { cumW[i + 1] = cumW[i] + weights[i] }

    var anchors: [(wordEndIdx: Int, frame: Int)] = []
    var usedValleys = Set<Int>()
    let spanFrames = max(1, endFrame - startFrame)
    let tolFrames = max(12, Int(Double(spanFrames) * 0.22))
    var prevAnchorFrame = startFrame + 2
    for i in 0..<(words.count - 1) where isClauseEnd[i] {
        let expFrame = startFrame + Int((cumW[i + 1] / max(1e-6, totalW)) * Double(spanFrames))
        var bestIdx: Int? = nil
        var bestDist = Int.max
        for (vi, v) in valleys.enumerated() where !usedValleys.contains(vi) {
            if v.centerFrame <= prevAnchorFrame + 4 || v.centerFrame >= endFrame - 4 { continue }
            let d = abs(v.centerFrame - expFrame)
            if d <= tolFrames && d < bestDist {
                bestDist = d
                bestIdx = vi
            }
        }
        if let vi = bestIdx {
            usedValleys.insert(vi)
            let vf = valleys[vi].centerFrame
            anchors.append((wordEndIdx: i + 1, frame: vf))
            prevAnchorFrame = vf
        }
    }

    // 6. Energy-weighted time warping inside each clause segment
    let energyFloor = max(Float(0.006), peakRms * 0.04)
    var cumE = [Double](repeating: 0, count: nFrames + 1)
    for i in 0..<nFrames {
        let e = max(Float(0), rms[i] - energyFloor)
        // Small epsilon keeps strictly increasing across quiet spans while heavily weighting speech
        cumE[i + 1] = cumE[i] + Double(powf(e, 0.65)) + 0.0025
    }

    var segBounds: [(wStart: Int, wEnd: Int, fStart: Int, fEnd: Int)] = []
    var curW = 0
    var curF = startFrame
    for a in anchors {
        segBounds.append((curW, a.wordEndIdx, curF, a.frame))
        curW = a.wordEndIdx
        curF = a.frame
    }
    segBounds.append((curW, words.count, curF, endFrame))

    var out: [WordTiming] = []
    out.reserveCapacity(words.count)
    var lastEndMs = startFrame * 10

    for seg in segBounds {
        guard seg.wEnd > seg.wStart else { continue }
        let segWTotal = max(1e-6, cumW[seg.wEnd] - cumW[seg.wStart])
        let e0 = cumE[min(nFrames, max(0, seg.fStart))]
        let e1 = cumE[min(nFrames, max(0, seg.fEnd + 1))]
        let eSpan = max(1e-6, e1 - e0)
        var scanF = seg.fStart

        for wi in seg.wStart..<seg.wEnd {
            let fracEnd = (cumW[wi + 1] - cumW[seg.wStart]) / segWTotal
            let targetE = e0 + fracEnd * eSpan
            while scanF < seg.fEnd && cumE[scanF + 1] < targetE {
                scanF += 1
            }
            let wStartMs = max(0, min(totalMs - 1, lastEndMs))
            let rawEndMs = (wi == seg.wEnd - 1) ? ((seg.fEnd + 1) * 10) : ((scanF + 1) * 10)
            let wEndMs = max(wStartMs + 1, min(totalMs, rawEndMs))
            out.append(WordTiming(word: words[wi], startMs: wStartMs, endMs: wEndMs))
            lastEndMs = wEndMs
        }
    }
    return out
}

public final class Speaker {
    private struct ChunkTiming {
        let idx: Int
        let text: String
        let startSample: Int
        var endSample: Int
        var finalized: Bool
        var wordTimings: [WordTiming]
    }

    private let tts: SpeechSynthesizer
    public let sink: Sink
    private let lock = NSLock()
    private var gen = 0, pending = 0, synthesizing = false
    private var marks: [(end: Int, text: String)] = []  // sentences put to the sink, by end sample
    private var chunkTimings: [ChunkTiming] = []
    private var turnId = 0
    private var syncGen = 0
    private var syncTimer: DispatchSourceTimer? = nil
    private let syncQueue = DispatchQueue(label: "entity.tts.sync", qos: .utility)
    private let syncPath = FileManager.default.homeDirectoryForCurrentUser
        .appendingPathComponent(".entity/cos/tts_sync.json")
    private var cont: AsyncStream<(String, Double, Int)>.Continuation!
    public private(set) var ttfa: [Double] = []
    private var cache: [String: [Float]] = [:]
    public var onFirstAudio: ((String, Double) -> Void)?
    private var putTotal = 0

    private func writeSyncPayloadNow(
        turnId: Int,
        chunkIdx: Int,
        totalChunks: Int,
        chunkText: String,
        allChunks: [String],
        startedAtMs: Int64,
        audioDurationMs: Int64,
        playedMs: Int64,
        finalized: Bool,
        state: String,
        wordTimings: [WordTiming] = []
    ) {
        let nowMs = Int64(Date().timeIntervalSince1970 * 1000.0)
        var payload: [String: Any] = [
            "turn_id": turnId,
            "chunk_idx": chunkIdx,
            "total_chunks": totalChunks,
            "chunk_text": chunkText,
            "all_chunks": allChunks,
            "started_at_ms": startedAtMs,
            "audio_duration_ms": audioDurationMs,
            "played_ms": playedMs,
            "finalized": finalized,
            "sample_rate": TTS_SR,
            "state": state,
            "updated_at_ms": nowMs,
        ]
        if !wordTimings.isEmpty {
            payload["word_timings"] = wordTimings.map { [$0.word, $0.startMs, $0.endMs] }
        }
        guard let data = try? JSONSerialization.data(withJSONObject: payload) else { return }
        let dir = syncPath.deletingLastPathComponent()
        try? FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        let tmp = dir.appendingPathComponent(".tts_sync.json.tmp")
        if (try? data.write(to: tmp, options: .atomic)) != nil {
            _ = rename(tmp.path, syncPath.path)
        }
    }

    private func stopSyncTimerLocked() {
        syncTimer?.cancel()
        syncTimer = nil
    }

    private func ensureSyncTickerLocked() {
        guard syncTimer == nil else { return }
        let mySyncGen = syncGen
        let timer = DispatchSource.makeTimerSource(queue: syncQueue)
        timer.schedule(deadline: .now(), repeating: .milliseconds(40), leeway: .milliseconds(5))
        timer.setEventHandler { [weak self] in
            guard let self else { return }
            self.lock.lock()
            guard self.syncGen == mySyncGen else {
                self.lock.unlock()
                return
            }
            let isBusy = self.synthesizing || self.pending > 0 || self.sink.busy
            let played = self.sink.played
            let timings = self.chunkTimings
            let tid = self.turnId
            if !isBusy {
                self.stopSyncTimerLocked()
            }
            self.lock.unlock()

            guard !timings.isEmpty else { return }

            let nowMs = Int64(Date().timeIntervalSince1970 * 1000.0)
            let allTexts = timings.map(\.text)
            if !isBusy {
                let last = timings.last!
                let durMs = max(1, Int64(Double(last.endSample - last.startSample) * 1000.0 / Double(TTS_SR)))
                self.writeSyncPayloadNow(
                    turnId: tid,
                    chunkIdx: last.idx,
                    totalChunks: timings.count,
                    chunkText: last.text,
                    allChunks: allTexts,
                    startedAtMs: nowMs - durMs,
                    audioDurationMs: durMs,
                    playedMs: durMs,
                    finalized: true,
                    state: "idle",
                    wordTimings: last.wordTimings
                )
                return
            }

            let active = timings.first(where: { played < $0.endSample || !$0.finalized }) ?? timings.last!
            let durMs = max(1, Int64(Double(active.endSample - active.startSample) * 1000.0 / Double(TTS_SR)))
            let elapsedMs = max(0, min(durMs, Int64(Double(played - active.startSample) * 1000.0 / Double(TTS_SR))))
            self.writeSyncPayloadNow(
                turnId: tid,
                chunkIdx: active.idx,
                totalChunks: timings.count,
                chunkText: active.text,
                allChunks: allTexts,
                startedAtMs: nowMs - elapsedMs,
                audioDurationMs: durMs,
                playedMs: elapsedMs,
                finalized: active.finalized,
                state: "speaking",
                wordTimings: active.wordTimings
            )
        }
        syncTimer = timer
        timer.resume()
    }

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
        syncGen += 1
        stopSyncTimerLocked()
        let played = sink.played
        let timings = chunkTimings
        let tid = turnId
        sink.clear()
        let heard = marks.filter { $0.end <= played }.map(\.text).joined(separator: " ")
        marks = []
        chunkTimings = []
        putTotal = sink.played
        lock.unlock()
        if was, !timings.isEmpty {
            let nowMs = Int64(Date().timeIntervalSince1970 * 1000.0)
            let active = timings.first(where: { played < $0.endSample || !$0.finalized }) ?? timings.last!
            let durMs = max(1, Int64(Double(active.endSample - active.startSample) * 1000.0 / Double(TTS_SR)))
            let elapsedMs = max(0, min(durMs, Int64(Double(played - active.startSample) * 1000.0 / Double(TTS_SR))))
            let allTexts = timings.map(\.text)
            syncQueue.async { [weak self] in
                self?.writeSyncPayloadNow(
                    turnId: tid,
                    chunkIdx: active.idx,
                    totalChunks: timings.count,
                    chunkText: active.text,
                    allChunks: allTexts,
                    startedAtMs: nowMs - elapsedMs,
                    audioDurationMs: durMs,
                    playedMs: elapsedMs,
                    finalized: active.finalized,
                    state: "interrupted",
                    wordTimings: active.wordTimings
                )
            }
        }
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
            if !sink.busy {
                marks = []
                chunkTimings = []
                turnId += 1
                syncGen += 1
                stopSyncTimerLocked()
                putTotal = sink.played
            }  // a fresh utterance
        }
        lock.unlock()
        guard live else { return }
        defer { lock.lock(); synthesizing = false; lock.unlock() }
        var first = true
        for s in (cache[text] != nil ? [text] : sentences(text)) {
            guard current(g) else { return }
            let cached = cache[s]
            if cached == nil, #available(macOS 15.0, iOS 18.0, *), let fast = tts as? FastStreamingTts {
                do {
                    let frames = try await fast.stream(s)
                    var sentSamples = 0
                    var chunkPcm: [Float] = []
                    var timingIdx: Int? = nil
                    for try await frame in frames {
                        guard current(g) else { return }
                        chunkPcm.append(contentsOf: frame)
                        lock.lock()
                        if timingIdx == nil {
                            let idx = chunkTimings.count
                            chunkTimings.append(ChunkTiming(idx: idx, text: s, startSample: putTotal, endSample: putTotal + frame.count, finalized: false, wordTimings: []))
                            timingIdx = idx
                            ensureSyncTickerLocked()
                        } else if let idx = timingIdx, idx < chunkTimings.count {
                            chunkTimings[idx].endSample = putTotal + frame.count
                        }
                        sink.put(frame)
                        putTotal += frame.count
                        sentSamples += frame.count
                        lock.unlock()
                        if first {
                            let ms = (now() - t0) * 1000
                            ttfa.append(ms)
                            log(String(format: "tts first audio %.0f ms  (%@)", ms, String(s.prefix(40))))
                            onFirstAudio?(s, ms)
                            first = false
                        }
                    }
                    if sentSamples > 0, current(g) {
                        let wt = alignWordsToPcm(text: s, samples: chunkPcm, sampleRate: TTS_SR)
                        lock.lock()
                        if let idx = timingIdx, idx < chunkTimings.count {
                            chunkTimings[idx].endSample = putTotal
                            chunkTimings[idx].finalized = true
                            chunkTimings[idx].wordTimings = wt
                        }
                        marks.append((putTotal, s))
                        lock.unlock()
                    }
                } catch {
                    log("tts stream error on \"\(s.prefix(40))\": \(error)")
                }
                continue
            }
            var a = cached
            if a == nil {
                do { a = try await tts.synth(s) } catch { log("tts error on \"\(s.prefix(40))\": \(error)") }
            }
            guard let a, current(g) else { return }
            let wt = alignWordsToPcm(text: s, samples: a, sampleRate: TTS_SR)
            lock.lock()
            let cIdx = chunkTimings.count
            chunkTimings.append(ChunkTiming(idx: cIdx, text: s, startSample: putTotal, endSample: putTotal + a.count, finalized: true, wordTimings: wt))
            ensureSyncTickerLocked()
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
