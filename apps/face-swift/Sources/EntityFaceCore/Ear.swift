// The ear: Silero VAD (32 ms frames) → turn end (Smart Turn v3.2 on the turn's audio) → Parakeet TDT v3.
import CoreML
import FluidAudio
import Foundation

public let SR = 16000
public let BLOCK = 512  // 32 ms at 16 kHz, as the mic delivers it

private func feature(_ out: MLFeatureProvider, _ sub: String) -> MLMultiArray? {
    for n in out.featureNames where n.contains(sub) { return out.featureValue(for: n)?.multiArrayValue }
    return nil
}

private func fill(_ a: MLMultiArray, _ xs: [Float], at off: Int = 0) {
    let p = a.dataPointer.assumingMemoryBound(to: Float.self)
    xs.withUnsafeBufferPointer { b in (p + off).update(from: b.baseAddress!, count: b.count) }
}

/// Silero VAD v6, one 512-sample frame (plus 64 samples of context) per call. <1 ms on CPU.
public final class Vad {
    private let m: MLModel
    private let audio, hs, cs: MLMultiArray
    private var h = [Float](repeating: 0, count: 128), c = [Float](repeating: 0, count: 128)
    private var ctx = [Float](repeating: 0, count: 64)

    public init(_ url: URL) throws {
        m = try Models.load(url, units: .cpuOnly)
        audio = try MLMultiArray(shape: [1, 576], dataType: .float32)
        hs = try MLMultiArray(shape: [1, 128], dataType: .float32)
        cs = try MLMultiArray(shape: [1, 128], dataType: .float32)
    }

    public func callAsFunction(_ block: [Float]) throws -> Float {
        fill(audio, ctx); fill(audio, block, at: 64); fill(hs, h); fill(cs, c)
        let out = try m.prediction(from: MLDictionaryFeatureProvider(dictionary: ["audio_input": audio, "hidden_state": hs, "cell_state": cs]))
        guard let p = feature(out, "vad_output"), let nh = feature(out, "new_hidden_state"), let nc = feature(out, "new_cell_state") else {
            throw FaceError("vad: missing outputs")
        }
        for i in 0..<128 { h[i] = nh[i].floatValue; c[i] = nc[i].floatValue }
        ctx = Array(block.suffix(64))
        return p[0].floatValue
    }
}

/// Smart Turn v3.2: P(the speaker has finished the turn) from the last 8 s of audio (intonation, pace).
public final class SmartTurn {
    private let m: MLModel
    private let input: MLMultiArray
    public static let window = 128_000

    public init(_ url: URL) throws {
        m = try Models.load(url, units: .cpuAndNeuralEngine)
        input = try MLMultiArray(shape: [1, NSNumber(value: Self.window)], dataType: .float32)
        _ = try prob([Float](repeating: 0.001, count: SR))  // warm
    }

    public func prob(_ audio: [Float]) throws -> Float {
        let tail = Array(audio.suffix(Self.window))
        let p = input.dataPointer.assumingMemoryBound(to: Float.self)
        p.update(repeating: 0, count: Self.window)  // zeros at the front, most recent audio last
        fill(input, tail, at: Self.window - tail.count)
        let out = try m.prediction(from: MLDictionaryFeatureProvider(dictionary: ["audio": input]))
        guard let r = feature(out, "probability") else { throw FaceError("smart turn: no output") }
        return r[0].floatValue
    }
}

/// VAD probabilities → turn start / turn end. Hysteresis to start; to end, a short silence plus
/// Smart Turn's "finished", or a long silence regardless.
public final class Turns {
    public enum Event {
        case start
        case end(audio: [Float], silentBlocks: Int, turnProb: Float?, turnMs: Double)
    }

    public let on: Float = 0.5, off: Float = 0.35
    public let startN = 3          // 96 ms of speech starts a turn
    public let preN = 20           // 640 ms pre-roll kept for the STT (prevents soft/barge-in onset clipping)
    public let checkN: Int         // first Smart Turn check after this much silence
    public let maxN: Int           // end regardless after this much silence
    public let smart: SmartTurn?
    public let smartThreshold: Float

    public private(set) var speaking = false
    /// Read-only snapshot of buffered speech audio while user is actively speaking (for non-blocking partial STT).
    public var currentAudio: [Float] { speaking ? utt : [] }
    private var run = 0, dipRun = 0, nextCheck = 0, voicedBlocks = 0
    private var pre: [[Float]] = []
    private var utt: [Float] = []
    public var turnMs: [Double] = []

    /// Minimum voiced blocks (~1.2 s) before Smart Turn is allowed to end a turn on the first silence check.
    /// Prevents short mid-thought starters ("Well, I think...", "And...") from being cut off prematurely.
    private let minVoicedForEarlySmart = max(1, 1200 * SR / 1000 / BLOCK)

    public init(smart: SmartTurn?, checkMs: Int, endMs: Int, smartThreshold: Float = 0.88) {
        self.smart = smart
        self.smartThreshold = smartThreshold
        checkN = max(1, checkMs * SR / 1000 / BLOCK)
        maxN = max(1, endMs * SR / 1000 / BLOCK)
        nextCheck = checkN
    }

    public func reset() {
        speaking = false
        run = 0
        dipRun = 0
        voicedBlocks = 0
        nextCheck = checkN
        pre = []
        utt = []
    }

    public func push(_ b: [Float], _ p: Float, on onOverride: Float? = nil, startNOverride: Int? = nil, minRms: Float = 0, suppressStart: Bool = false) -> Event? {
        let on = onOverride ?? self.on
        let needStart = startNOverride ?? self.startN
        if !speaking {
            pre = Array((pre + [b]).suffix(preN + max(startN, needStart)))
            if suppressStart {
                run = 0
                dipRun = 0
                return nil
            }
            let loudEnough: Bool
            if minRms > 0 {
                var sumSq: Float = 0
                for x in b { sumSq += x * x }
                loudEnough = sqrtf(sumSq / Float(max(1, b.count))) >= minRms
            } else {
                loudEnough = true
            }
            if p >= on && loudEnough {
                run += 1
                dipRun = 0
            } else if run > 0 && p >= off && dipRun == 0 {
                // Allow a single 32 ms consonant/plosive dip without discarding onset progress
                dipRun = 1
            } else {
                run = 0
                dipRun = 0
            }
            if run >= needStart {
                speaking = true; voicedBlocks = run; run = 0; dipRun = 0; nextCheck = checkN
                utt = pre.flatMap { $0 }; pre = []
                return .start
            }
            return nil
        }
        utt += b
        if p < off { run += 1 } else { voicedBlocks += 1; run = 0; nextCheck = checkN }
        var prob: Float? = nil, ms = 0.0
        var done = run >= maxN
        let effNextCheck = voicedBlocks < minVoicedForEarlySmart ? max(nextCheck, min(maxN, checkN + (checkN / 2))) : nextCheck
        if !done, let smart, run >= effNextCheck {
            let t = now()
            prob = (try? smart.prob(utt)) ?? 0
            ms = (now() - t) * 1000
            turnMs.append(ms)
            if prob! >= smartThreshold { done = true } else { nextCheck = run + 5 }  // ask again 160 ms later
        }
        guard done else { return nil }
        speaking = false
        let n = run
        run = 0
        voicedBlocks = 0
        let audio = utt
        utt = []
        return .end(audio: audio, silentBlocks: n, turnProb: prob, turnMs: ms)
    }
}

/// Parakeet / Phonon-2.5 / Bark 3.0 Clean (ANE) STT, one call per turn.
public final class Stt {
    public let asr: AsrManager
    public let variant: String

    public init(_ asr: AsrManager, variant: String = "v3") { self.asr = asr; self.variant = variant }

    public static func load(variant: String = "v3") async throws -> Stt {
        let (v, repo): (AsrModelVersion, Repo) = {
            switch variant.lowercased() {
            case "phonon2", "phonon-2": return (.phonon2, .phonon2)
            case "phonon25", "phonon-2.5": return (.phonon25, .phonon25)
            case "bark3", "bark-3": return (.bark3, .bark3)
            case "bark3-clean", "bark3clean", "bark-3-clean": return (.bark3Clean, .bark3Clean)
            default: return (.v3, .parakeetV3)
            }
        }()
        let models = try await AsrModels.downloadAndLoad(to: Models.fluid.appendingPathComponent(repo.folderName), version: v)
        let asr = AsrManager(config: .default)
        try await asr.loadModels(models)
        let s = Stt(asr, variant: variant)
        _ = try? await s.transcribe((0..<SR).map { _ in Float.random(in: -1e-3...1e-3) })  // warm
        return s
    }

    public func transcribe(_ samples: [Float]) async throws -> String {
        var st = TdtDecoderState.make(decoderLayers: await asr.decoderLayerCount)
        let r = try await asr.transcribe(samples, decoderState: &st)
        return r.text.trimmingCharacters(in: .whitespacesAndNewlines)
    }
}
