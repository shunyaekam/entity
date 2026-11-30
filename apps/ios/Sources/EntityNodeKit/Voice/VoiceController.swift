import AVFoundation
import EntityFaceCore
import Foundation
import Observation

public enum VoiceMode: String, CaseIterable, Equatable, Sendable {
    case off = "Off"
    case pushToTalk = "Push to Talk"
    case handsFree = "Hands-Free"
}

public enum VoicePipelineState: Equatable, Sendable {
    case unloaded
    case loadingModels(stage: String)
    case ready
    case listening
    case transcribing
    case speaking
    case error(String)

    public var label: String {
        switch self {
        case .unloaded: return "Models not loaded"
        case .loadingModels(let stage): return stage
        case .ready: return "Ready"
        case .listening: return "Listening"
        case .transcribing: return "Transcribing…"
        case .speaking: return "Speaking"
        case .error(let msg): return msg
        }
    }

    public var isReady: Bool {
        switch self {
        case .ready, .listening, .transcribing, .speaking: return true
        default: return false
        }
    }
}

/// On-device voice controller for iOS/iPadOS reusing `EntityFaceCore` (`apps/face-swift`):
///   Ear:   AVAudioEngine (VoiceProcessingIO AEC) -> Silero VAD (32 ms) -> Smart Turn v3.2 -> Parakeet TDT v3
///   Mouth: Kokoro 82M ANE v3 -> Speaker -> AVAudioPlayerNode (sentence-streamed, barge-in + heard tracking)
/// Supports both Push-to-Talk and Hands-Free full-duplex conversation.
@MainActor
@Observable
public final class VoiceController {
    public private(set) var mode: VoiceMode = .off
    public private(set) var state: VoicePipelineState = .unloaded
    public private(set) var audioLevel: Float = 0
    public private(set) var isPushToTalkPressed: Bool = false
    public private(set) var lastHeardText: String = ""
    public private(set) var lastSpokenText: String = ""
    public private(set) var modelsCachedOnDisk: Bool = false
    public var voiceName: String = "af_heart"
    public var useSmartTurn: Bool = true
    public var speakReplies: Bool = true

    /// Callback invoked when STT finishes a user utterance (including barge-in `heard` sentences).
    public var onYouSaid: ((SaidPayload) -> Void)?
    /// Callback invoked when the user barges in or hits hush so the core can receive `face.hush`.
    public var onHush: (() -> Void)?

    // EntityFaceCore components
    private var vad: Vad?
    private var smartTurn: SmartTurn?
    private var stt: Stt?
    private var tts: Tts?
    private var audioIO: AudioIO?
    private var speaker: Speaker?
    private var talker: Talker?
    private var turns: Turns?

    private var earTask: Task<Void, Never>?
    private let ptt = PTTAccumulator()

    private final class PTTAccumulator: @unchecked Sendable {
        private let lock = NSLock()
        private var buffer: [Float] = []
        private var capturing = false
        private var barge = false
        private var bargeHeard = ""

        func begin(barge: Bool, heard: String) {
            lock.lock()
            buffer.removeAll(keepingCapacity: true)
            self.barge = barge
            self.bargeHeard = heard
            capturing = true
            lock.unlock()
        }

        func appendIfCapturing(_ block: [Float]) {
            lock.lock()
            if capturing { buffer.append(contentsOf: block) }
            lock.unlock()
        }

        func finish() -> (samples: [Float], barge: Bool, heard: String) {
            lock.lock()
            capturing = false
            let out = (buffer, barge, bargeHeard)
            buffer.removeAll(keepingCapacity: false)
            lock.unlock()
            return out
        }

        func reset() {
            lock.lock()
            capturing = false
            buffer.removeAll()
            lock.unlock()
        }
    }

    public init() {
        refreshCacheStatus()
    }

    public func refreshCacheStatus() {
        modelsCachedOnDisk = Models.isCached(Models.vad) && Models.isCached(Models.turn)
    }

    public var cacheDirectoryPath: String {
        let p = Models.cache.path
        let home = NSHomeDirectory()
        if p.hasPrefix(home) { return "~" + p.dropFirst(home.count) }
        return p
    }

    /// Download (if missing) and load Silero VAD, Smart Turn v3.2, Parakeet TDT v3, and Kokoro 82M ANE v3.
    public func loadModels() async {
        if case .loadingModels = state { return }
        if stt != nil && tts != nil && vad != nil {
            state = .ready
            return
        }
        do {
            state = .loadingModels(stage: "Fetching Silero VAD…")
            let vadURL = try await Models.hf(Models.vad)
            let loadedVad = try Vad(vadURL)

            var loadedSmart: SmartTurn? = nil
            if useSmartTurn {
                state = .loadingModels(stage: "Fetching Smart Turn v3.2…")
                let turnURL = try await Models.hf(Models.turn)
                loadedSmart = try SmartTurn(turnURL)
            }

            state = .loadingModels(stage: "Loading Parakeet TDT v3…")
            let loadedStt = try await Stt.load()

            state = .loadingModels(stage: "Loading Kokoro 82M ANE…")
            let loadedTts = try await Tts.load(voice: voiceName, gpuTail: true)

            self.vad = loadedVad
            self.smartTurn = loadedSmart
            self.stt = loadedStt
            self.tts = loadedTts
            self.talker = makeTalker()
            self.turns = Turns(smart: loadedSmart, checkMs: 480, endMs: useSmartTurn ? 1400 : 600)
            refreshCacheStatus()
            state = .ready
        } catch {
            state = .error("Voice load failed: \(error.localizedDescription)")
        }
    }

    /// Switch between `.off`, `.pushToTalk`, and `.handsFree`.
    public func setMode(_ newMode: VoiceMode) async {
        if newMode == mode { return }
        stopAudioPipeline()
        mode = newMode
        guard newMode != .off else {
            state = stt != nil ? .ready : .unloaded
            audioLevel = 0
            return
        }

        let granted = await requestMicrophonePermission()
        guard granted else {
            mode = .off
            state = .error("Microphone permission denied")
            return
        }

        if stt == nil || tts == nil || vad == nil {
            await loadModels()
            guard state.isReady else {
                mode = .off
                return
            }
        }

        do {
            try startAudioPipeline(handsFree: newMode == .handsFree)
        } catch {
            mode = .off
            state = .error("Audio error: \(error.localizedDescription)")
        }
    }

    /// Push-to-talk press: immediately barges in if Kokoro is speaking and starts capturing 16 kHz audio.
    public func beginPushToTalk() {
        guard mode == .pushToTalk else { return }
        isPushToTalkPressed = true
        var wasSpeaking = false
        var heard = ""
        if let speaker, speaker.speaking {
            let res = speaker.stop()
            wasSpeaking = res.was
            heard = res.heard
            if wasSpeaking { onHush?() }
        }
        ptt.begin(barge: wasSpeaking, heard: heard)
        state = .listening
    }

    /// Push-to-talk release: finalizes buffered speech directly into Parakeet TDT v3 and emits `you.said`.
    public func endPushToTalk() {
        guard isPushToTalkPressed else { return }
        isPushToTalkPressed = false
        let res = ptt.finish()

        guard res.samples.count >= SR / 5 else { // ignore taps < 200 ms
            state = .ready
            return
        }
        Task {
            await transcribeAndEmit(samples: res.samples, tEnd: now(), bargeIn: res.barge, heardBefore: res.heard)
        }
    }

    /// Speak a `mind.said` reply through Kokoro 82M ANE v3 (sentence-streamed).
    public func speak(_ text: String) {
        let clean = text.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !clean.isEmpty, speakReplies else { return }
        lastSpokenText = clean
        if speaker == nil, let tts {
            if audioIO == nil {
                audioIO = try? AudioIO(mic: mode != .off)
            }
            if let io = audioIO {
                speaker = Speaker(tts, io)
            }
        }
        guard let speaker else { return }
        state = .speaking
        speaker.say(clean)
        // Return to ready/listening once playback completes.
        Task { [weak self] in
            try? await Task.sleep(nanoseconds: 250_000_000)
            while let self, let sp = self.speaker, sp.speaking {
                try? await Task.sleep(nanoseconds: 120_000_000)
            }
            guard let self else { return }
            if self.state == .speaking {
                self.state = self.mode == .handsFree ? .listening : .ready
            }
        }
    }

    /// Immediate barge-in / hush (`face.hush` or tap to stop speaking).
    public func hush(notifyCore: Bool = true) {
        if let res = speaker?.stop(), res.was {
            if notifyCore { onHush?() }
        }
        if state == .speaking {
            state = mode == .handsFree ? .listening : .ready
        }
    }

    public func stopAudioPipeline() {
        earTask?.cancel()
        earTask = nil
        _ = speaker?.stop()
        audioIO?.stop()
        audioIO = nil
        speaker = nil
        turns?.reset()
        isPushToTalkPressed = false
        ptt.reset()
        audioLevel = 0
    }

    private func startAudioPipeline(handsFree: Bool) throws {
        guard let tts else { throw FaceError("TTS not loaded") }
        let io = try AudioIO(mic: true)
        final class LevelGate: @unchecked Sendable {
            var lastTime: CFAbsoluteTime = 0
            var lastVal: Float = -1
        }
        let gate = LevelGate()
        io.onLevel = { [weak self] level in
            let nowT = CFAbsoluteTimeGetCurrent()
            guard nowT - gate.lastTime >= 0.08, abs(level - gate.lastVal) >= 0.03 || level == 0 else { return }
            gate.lastTime = nowT
            gate.lastVal = level
            Task { @MainActor [weak self] in
                self?.audioLevel = level
            }
        }
        let sp = Speaker(tts, io)
        self.audioIO = io
        self.speaker = sp
        self.turns?.reset()
        state = handsFree ? .listening : .ready

        let blocks = io.blocks!
        let localVad = self.vad
        let localTurns = self.turns
        let localPtt = self.ptt
        let bargeThreshold: Float = 0.7

        earTask = Task.detached { [weak self] in
            var barged = false
            var bargeHeard = ""
            for await block in blocks {
                if Task.isCancelled { break }
                guard let self else { break }

                let currentMode = await MainActor.run { self.mode }
                if currentMode == .pushToTalk {
                    localPtt.appendIfCapturing(block)
                    continue
                }

                // Hands-free mode: Silero VAD (32 ms) + Smart Turn v3.2 + echo-cancelled barge-in.
                guard let localVad, let localTurns else { continue }
                let prob = (try? localVad(block)) ?? 0
                let talking = sp.speaking
                switch localTurns.push(block, prob, on: talking ? bargeThreshold : nil) {
                case .start?:
                    barged = false
                    bargeHeard = ""
                    if talking {
                        let r = sp.stop()
                        if r.was {
                            barged = true
                            bargeHeard = r.heard
                            await MainActor.run { self.onHush?() }
                        }
                    }
                    await MainActor.run { self.state = .listening }

                case .end(let audio, let silentBlocks, _, _)?:
                    let tEnd = now() - Double(silentBlocks * BLOCK) / Double(SR)
                    let b = barged
                    let h = bargeHeard
                    await self.transcribeAndEmit(samples: audio, tEnd: tEnd, bargeIn: b, heardBefore: h)

                case nil:
                    break
                }
            }
        }
    }

    private func transcribeAndEmit(samples: [Float], tEnd: Double, bargeIn: Bool, heardBefore: String) async {
        guard let stt else { return }
        state = .transcribing
        do {
            let text = try await stt.transcribe(samples)
            let latencyMs = max(0, Int(((now() - tEnd) * 1000).rounded()))
            let audioMs = samples.count * 1000 / SR
            if !text.isEmpty {
                lastHeardText = text
                let payload = SaidPayload(
                    text: text,
                    audioMs: audioMs,
                    latencyMs: latencyMs,
                    bargeIn: bargeIn,
                    heard: bargeIn ? heardBefore : nil
                )
                onYouSaid?(payload)
            }
            state = mode == .handsFree ? .listening : .ready
        } catch {
            state = .error("STT error: \(error.localizedDescription)")
        }
    }

    private func requestMicrophonePermission() async -> Bool {
        #if os(iOS)
        return await AVAudioApplication.requestRecordPermission()
        #else
        return true
        #endif
    }
}
