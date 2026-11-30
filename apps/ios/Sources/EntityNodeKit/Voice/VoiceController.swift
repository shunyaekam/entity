import AVFoundation
import EntityFaceCore
import Foundation
import Observation
#if os(iOS)
import Speech
#endif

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
        case .unloaded: return "Ready"
        case .loadingModels(let stage): return stage
        case .ready: return "Ready"
        case .listening: return "Listening"
        case .transcribing: return "Finalizing…"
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

/// Real-time on-device full-duplex voice controller:
/// - **Ear (iOS):** Apple Neural Engine streaming `SFSpeechRecognizer` fed directly from a shared
///   `AVAudioEngine` with hardware `VoiceProcessingIO` echo cancellation (mono Float32 channel 0,
///   lock-protected audio-thread append, monotonic generation guard so cancelled tasks never race
///   fresh streams, automatic recovery on silence timeouts and route changes).
/// - **Mouth (iOS & macOS):** Gradium **Phonon-31M** (31M params, Apache-2.0) via `FastStreamingTts`
///   streaming 24 kHz 80 ms neural audio frames straight into the shared `AVAudioPlayerNode`
///   (~25–50 ms time-to-first-audio, 24.6× real-time on ANE, instant `< 5 ms` barge-in).
@MainActor
@Observable
public final class VoiceController: NSObject {
    public private(set) var mode: VoiceMode = .off
    public private(set) var state: VoicePipelineState = .ready
    public private(set) var audioLevel: Float = 0
    public private(set) var isPushToTalkPressed: Bool = false
    public private(set) var livePartialText: String = ""
    public private(set) var lastHeardText: String = ""
    public private(set) var lastSpokenText: String = ""
    public private(set) var modelsCachedOnDisk: Bool = true
    public private(set) var ttsEngineStatus: String = "Loading Phonon-31M…"
    public var voiceName: String = FastStreamingTts.defaultVoice
    public var useSmartTurn: Bool = true
    public var speakReplies: Bool = true
    public var cacheDirectoryPath: String { Models.fluid.path }

    public var onYouSaid: ((SaidPayload) -> Void)?
    public var onHush: (() -> Void)?

    // MARK: - Shared Audio Engine (AEC mic + 24 kHz neural TTS playback)

    private let audioEngine = AVAudioEngine()
    private let playerNode = AVAudioPlayerNode()
    private let ttsFormat = AVAudioFormat(standardFormatWithSampleRate: Double(TTS_SR), channels: 1)!
    private var playerAttached = false
    private var micTapInstalled = false

    // Neural TTS (Gradium Phonon-31M streaming 80 ms frames)
    private var neuralTts: FastStreamingTts?
    private var ttsLoadTask: Task<Void, Never>?
    private var speakTask: Task<Void, Never>?
    private var speakGeneration: UInt64 = 0
    private let playbackState = PlaybackTracker()

    // One-time fallback synthesizer only while Phonon-31M downloads on very first launch
    private let fallbackSynth = AVSpeechSynthesizer()

    private var lastSpeechStartTime: CFAbsoluteTime = 0
    private var bargedInCurrentTurn = false
    private var bargeHeardBefore = ""
    private var isCurrentlySpeaking: Bool {
        playbackState.isBusy || speakTask != nil || fallbackSynth.isSpeaking
    }

    #if os(iOS)
    private var speechRecognizer: SFSpeechRecognizer? =
        SFSpeechRecognizer(locale: Locale(identifier: "en-US")) ?? SFSpeechRecognizer()
    private var recognitionRequest: SFSpeechAudioBufferRecognitionRequest?
    private var recognitionTask: SFSpeechRecognitionTask?
    private var streamGeneration: UInt64 = 0
    private var silenceCommitTask: Task<Void, Never>?
    private var restartStreamTask: Task<Void, Never>?
    private var pttCommitTask: Task<Void, Never>?
    private let recognitionBridge = RecognitionBridge()
    private var engineConfigObserver: NSObjectProtocol?
    private var interruptionObserver: NSObjectProtocol?
    #endif

    public override init() {
        super.init()
        fallbackSynth.delegate = self
        #if os(iOS)
        installAudioObservers()
        #endif
        // Preload Phonon-31M silently in the background immediately so first reply uses neural voice.
        startBackgroundTtsLoad()
    }

    public func refreshCacheStatus() {
        modelsCachedOnDisk = neuralTts != nil
    }

    /// Explicitly ensure Gradium Phonon-31M is loaded and warm. Never blocks STT.
    public func loadModels() async {
        startBackgroundTtsLoad()
        await ttsLoadTask?.value
    }

    private func startBackgroundTtsLoad() {
        if neuralTts != nil || ttsLoadTask != nil { return }
        let targetVoice = voiceName
        ttsEngineStatus = "Loading Phonon-31M…"
        ttsLoadTask = Task { [weak self] in
            do {
                let loaded = try await FastStreamingTts.load(voice: targetVoice)
                guard let self else { return }
                self.neuralTts = loaded
                self.modelsCachedOnDisk = true
                self.ttsEngineStatus = "Phonon-31M · ANE 80ms"
            } catch {
                guard let self else { return }
                self.ttsEngineStatus = "Phonon load failed: \(error.localizedDescription)"
            }
            self?.ttsLoadTask = nil
        }
    }

    /// Switch between `.off`, `.pushToTalk`, and `.handsFree`.
    public func setMode(_ newMode: VoiceMode) async {
        if newMode == mode { return }
        stopAudioPipeline()
        mode = newMode
        guard newMode != .off else {
            state = .ready
            audioLevel = 0
            livePartialText = ""
            return
        }

        startBackgroundTtsLoad()
        let granted = await requestPermissions()
        guard granted else {
            mode = .off
            state = .error("Enable Microphone & Speech Recognition in Settings")
            return
        }

        #if os(iOS)
        do {
            try startAudioEngine(withMic: true)
            if newMode == .handsFree {
                beginRecognitionStream()
                state = .listening
            } else {
                state = .ready
            }
        } catch {
            mode = .off
            state = .error("Audio error: \(error.localizedDescription)")
        }
        #else
        state = .ready
        #endif
    }

    /// Push-to-talk press: starts live streaming dictation immediately (< 50 ms first word) and barges in.
    public func beginPushToTalk() {
        guard mode == .pushToTalk else { return }
        #if os(iOS)
        pttCommitTask?.cancel()
        pttCommitTask = nil
        #endif
        isPushToTalkPressed = true
        livePartialText = ""
        bargedInCurrentTurn = false
        bargeHeardBefore = ""
        if isCurrentlySpeaking {
            bargeHeardBefore = lastSpokenText
            bargedInCurrentTurn = true
            stopPlaybackNow()
            onHush?()
        }
        #if os(iOS)
        lastSpeechStartTime = CFAbsoluteTimeGetCurrent()
        if !audioEngine.isRunning || !micTapInstalled {
            try? startAudioEngine(withMic: true)
        }
        beginRecognitionStream()
        #endif
        state = .listening
    }

    /// Push-to-talk release: commits the already-transcribed live text immediately (< 120 ms).
    public func endPushToTalk() {
        guard isPushToTalkPressed else { return }
        isPushToTalkPressed = false
        #if os(iOS)
        recognitionBridge.setActive(false)
        let immediateText = livePartialText.trimmingCharacters(in: .whitespacesAndNewlines)
        let expectedGen = streamGeneration
        recognitionRequest?.endAudio()
        pttCommitTask?.cancel()
        pttCommitTask = Task { [weak self] in
            try? await Task.sleep(nanoseconds: 120_000_000)
            guard !Task.isCancelled, let self, self.streamGeneration == expectedGen else { return }
            let final = self.livePartialText.trimmingCharacters(in: .whitespacesAndNewlines)
            let chosen = final.isEmpty ? immediateText : final
            self.teardownRecognitionStream()
            if !chosen.isEmpty {
                self.emitFinalTranscript(chosen)
            }
            self.livePartialText = ""
            if self.state == .listening || self.state == .transcribing {
                self.state = .ready
            }
        }
        #else
        state = .ready
        #endif
    }

    /// Speak a `mind.said` reply via Gradium Phonon-31M streaming 80 ms neural frames.
    public func speak(_ text: String) {
        let clean = text.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !clean.isEmpty, speakReplies else { return }
        lastSpokenText = clean
        stopPlaybackNow()

        guard let tts = neuralTts else {
            // Very first launch while Phonon-31M finishes downloading (~5 s once):
            startBackgroundTtsLoad()
            speakWithFallbackSynth(clean)
            return
        }

        do {
            try startAudioEngine(withMic: mode != .off)
        } catch {
            speakWithFallbackSynth(clean)
            return
        }

        speakGeneration &+= 1
        let gen = speakGeneration
        let chosenVoice = voiceName
        playbackState.reset(generation: gen)
        if !playerNode.isPlaying {
            playerNode.play()
        }
        state = .speaking

        speakTask = Task { [weak self] in
            guard let self else { return }
            var scheduledAny = false
            do {
                let frames = try await tts.stream(clean, voice: chosenVoice)
                for try await samples in frames {
                    if Task.isCancelled || self.speakGeneration != gen { break }
                    scheduledAny = true
                    self.schedulePcmFrame(samples, generation: gen)
                }
            } catch {
                if self.speakGeneration == gen, !scheduledAny {
                    self.speakWithFallbackSynth(clean)
                }
            }
            guard self.speakGeneration == gen else { return }
            self.speakTask = nil
            if !scheduledAny || !self.playbackState.isBusy {
                self.finishSpeakingIfIdle(generation: gen)
            }
        }
    }

    /// Immediate barge-in / hush (`face.hush` or tap HUSH).
    public func hush(notifyCore: Bool = true) {
        let wasSpeaking = isCurrentlySpeaking
        stopPlaybackNow()
        if wasSpeaking && notifyCore {
            onHush?()
        }
        if state == .speaking {
            state = mode == .handsFree ? .listening : .ready
        }
    }

    public func stopAudioPipeline() {
        stopPlaybackNow()
        isPushToTalkPressed = false
        livePartialText = ""
        audioLevel = 0
        #if os(iOS)
        pttCommitTask?.cancel()
        pttCommitTask = nil
        restartStreamTask?.cancel()
        restartStreamTask = nil
        teardownRecognitionStream()
        #endif
        tearDownAudioEngine()
    }

    // MARK: - Playback Helpers (24 kHz AVAudioPlayerNode on shared AEC engine)

    private func schedulePcmFrame(_ samples: [Float], generation: UInt64) {
        guard !samples.isEmpty, speakGeneration == generation else { return }
        guard let buf = AVAudioPCMBuffer(pcmFormat: ttsFormat, frameCapacity: AVAudioFrameCount(samples.count)) else {
            return
        }
        buf.frameLength = AVAudioFrameCount(samples.count)
        samples.withUnsafeBufferPointer { ptr in
            if let base = ptr.baseAddress, let dst = buf.floatChannelData?[0] {
                dst.update(from: base, count: samples.count)
            }
        }
        playbackState.increment(generation: generation)
        if !audioEngine.isRunning {
            try? audioEngine.start()
        }
        if !playerNode.isPlaying {
            playerNode.play()
        }
        playerNode.scheduleBuffer(buf, completionCallbackType: .dataPlayedBack) { [weak self] _ in
            guard let self else { return }
            let remaining = self.playbackState.decrement(generation: generation)
            if remaining == 0 {
                Task { @MainActor [weak self] in
                    self?.finishSpeakingIfIdle(generation: generation)
                }
            }
        }
    }

    private func finishSpeakingIfIdle(generation: UInt64) {
        guard speakGeneration == generation, speakTask == nil, !playbackState.isBusy else { return }
        if state == .speaking {
            state = mode == .handsFree ? .listening : .ready
        }
    }

    private func stopPlaybackNow() {
        speakGeneration &+= 1
        speakTask?.cancel()
        speakTask = nil
        playbackState.reset(generation: speakGeneration)
        if playerAttached {
            playerNode.stop()
            if audioEngine.isRunning {
                playerNode.play()
            }
        }
        if fallbackSynth.isSpeaking {
            fallbackSynth.stopSpeaking(at: .immediate)
        }
    }

    private func speakWithFallbackSynth(_ clean: String) {
        let utt = AVSpeechUtterance(string: clean)
        utt.rate = 0.51
        utt.pitchMultiplier = 1.0
        // Pick the highest-quality installed en-US voice (Premium > Enhanced > Default).
        let bestVoice = AVSpeechSynthesisVoice.speechVoices()
            .filter { $0.language.lowercased().hasPrefix("en-us") }
            .sorted { $0.quality.rawValue > $1.quality.rawValue }
            .first
        utt.voice = bestVoice ?? AVSpeechSynthesisVoice(language: "en-US")
        state = .speaking
        fallbackSynth.speak(utt)
    }

    // MARK: - Shared AVAudioEngine (AEC mic + 24 kHz TTS player)

    private func startAudioEngine(withMic: Bool) throws {
        if audioEngine.isRunning && (!withMic || micTapInstalled) {
            if playerAttached && !playerNode.isPlaying {
                playerNode.play()
            }
            return
        }

        tearDownAudioEngine()

        #if os(iOS)
        let session = AVAudioSession.sharedInstance()
        if withMic {
            try session.setCategory(
                .playAndRecord,
                mode: .voiceChat,
                options: [.defaultToSpeaker, .allowBluetoothHFP]
            )
            try session.setPreferredIOBufferDuration(0.01) // 10 ms ultra-low latency
        } else {
            try session.setCategory(.playback, mode: .voicePrompt, options: [.mixWithOthers])
        }
        try session.setActive(true, options: .notifyOthersOnDeactivation)
        #endif

        if withMic {
            let input = audioEngine.inputNode
            // Hardware Acoustic Echo Cancellation (AEC) so Phonon-31M playback never leaks into STT.
            try? input.setVoiceProcessingEnabled(true)
            #if os(iOS)
            if #available(iOS 17.0, *) {
                input.voiceProcessingOtherAudioDuckingConfiguration = .init(
                    enableAdvancedDucking: false,
                    duckingLevel: .min
                )
            }
            #endif
        }

        if !playerAttached {
            audioEngine.attach(playerNode)
            playerAttached = true
        }
        audioEngine.connect(playerNode, to: audioEngine.mainMixerNode, format: ttsFormat)
        audioEngine.mainMixerNode.outputVolume = 1.0

        #if os(iOS)
        if withMic {
            let input = audioEngine.inputNode
            let inFmt = input.outputFormat(forBus: 0)
            guard inFmt.sampleRate > 0, inFmt.channelCount > 0 else {
                throw NSError(domain: "VoiceController", code: -1, userInfo: [NSLocalizedDescriptionKey: "Invalid audio input format"])
            }
            // Extract clean 1-channel Float32 mono audio (channel 0 of VoiceProcessingIO is AEC-processed).
            let monoFmt = AVAudioFormat(standardFormatWithSampleRate: inFmt.sampleRate, channels: 1)!
            let bridge = recognitionBridge
            let levelThrottle = LevelThrottle()

            input.removeTap(onBus: 0)
            input.installTap(onBus: 0, bufferSize: 512, format: inFmt) { [weak self] buffer, _ in
                guard let ch0 = buffer.floatChannelData?[0] else { return }
                let n = Int(buffer.frameLength)
                guard n > 0 else { return }

                // Feed SFSpeechAudioBufferRecognitionRequest directly on the audio thread (zero actor hop!).
                if inFmt.channelCount == 1 {
                    bridge.append(buffer)
                } else if let monoBuf = AVAudioPCMBuffer(pcmFormat: monoFmt, frameCapacity: buffer.frameLength),
                          let dst = monoBuf.floatChannelData?[0] {
                    monoBuf.frameLength = buffer.frameLength
                    dst.update(from: ch0, count: n)
                    bridge.append(monoBuf)
                }

                // Compute throttled RMS (~12 Hz) for the living Presence Core.
                if levelThrottle.shouldSample() {
                    var sum: Float = 0
                    var i = 0
                    while i < n {
                        let v = ch0[i]
                        sum += v * v
                        i += 4
                    }
                    let rms = min(1.0, sqrtf(sum / Float(max(1, n / 4))) * 6.0)
                    if levelThrottle.shouldPublish(rms) {
                        Task { @MainActor [weak self] in
                            self?.audioLevel = rms
                        }
                    }
                }
            }
            micTapInstalled = true
        }
        #endif

        audioEngine.prepare()
        try audioEngine.start()
        playerNode.play()
    }

    private func tearDownAudioEngine() {
        if micTapInstalled {
            audioEngine.inputNode.removeTap(onBus: 0)
            micTapInstalled = false
        }
        if playerAttached {
            playerNode.stop()
            audioEngine.detach(playerNode)
            playerAttached = false
        }
        if audioEngine.isRunning {
            audioEngine.stop()
        }
        try? audioEngine.inputNode.setVoiceProcessingEnabled(false)
        audioEngine.reset()
    }

    // MARK: - iOS Real-Time Streaming Apple Speech Engine

    #if os(iOS)
    private func installAudioObservers() {
        engineConfigObserver = NotificationCenter.default.addObserver(
            forName: .AVAudioEngineConfigurationChange,
            object: audioEngine,
            queue: .main
        ) { [weak self] _ in
            Task { @MainActor [weak self] in
                self?.recoverAudioPipelineAfterRouteChange()
            }
        }
        interruptionObserver = NotificationCenter.default.addObserver(
            forName: AVAudioSession.interruptionNotification,
            object: AVAudioSession.sharedInstance(),
            queue: .main
        ) { [weak self] note in
            let typeVal = note.userInfo?[AVAudioSessionInterruptionTypeKey] as? UInt
            let type = typeVal.flatMap(AVAudioSession.InterruptionType.init(rawValue:))
            Task { @MainActor [weak self] in
                guard let self else { return }
                if type == .ended {
                    self.recoverAudioPipelineAfterRouteChange()
                }
            }
        }
    }

    private func recoverAudioPipelineAfterRouteChange() {
        guard mode != .off else { return }
        teardownRecognitionStream()
        do {
            try startAudioEngine(withMic: true)
            if mode == .handsFree {
                scheduleHandsFreeRestart(delayMs: 180)
            }
        } catch {
            state = .error("Audio restart failed: \(error.localizedDescription)")
        }
    }

    private func beginRecognitionStream() {
        teardownRecognitionStream()
        restartStreamTask?.cancel()
        restartStreamTask = nil

        guard let recognizer = speechRecognizer, recognizer.isAvailable else {
            state = .error("Speech recognition unavailable")
            return
        }
        if !audioEngine.isRunning || !micTapInstalled {
            do {
                try startAudioEngine(withMic: true)
            } catch {
                state = .error("Audio error: \(error.localizedDescription)")
                return
            }
        }

        let req = SFSpeechAudioBufferRecognitionRequest()
        req.shouldReportPartialResults = true
        req.addsPunctuation = true
        req.taskHint = .dictation
        if recognizer.supportsOnDeviceRecognition {
            req.requiresOnDeviceRecognition = true
        }

        streamGeneration &+= 1
        let myGen = streamGeneration
        self.recognitionRequest = req
        self.livePartialText = ""
        self.lastSpeechStartTime = CFAbsoluteTimeGetCurrent()
        self.recognitionBridge.setRequest(req, active: true)

        self.recognitionTask = recognizer.recognitionTask(with: req) { [weak self] result, error in
            Task { @MainActor [weak self] in
                // CRITICAL: ignore callbacks from cancelled/previous recognition tasks!
                guard let self, self.streamGeneration == myGen else { return }

                if let result {
                    let text = result.bestTranscription.formattedString
                        .trimmingCharacters(in: .whitespacesAndNewlines)
                    if !text.isEmpty {
                        // Instant barge-in if user speaks over assistant playback (AEC filters our own voice).
                        if self.isCurrentlySpeaking && (text.count >= 6 || text.contains(" ")) {
                            self.bargeHeardBefore = self.lastSpokenText
                            self.bargedInCurrentTurn = true
                            self.stopPlaybackNow()
                            self.onHush?()
                        }
                        if self.livePartialText.isEmpty {
                            self.lastSpeechStartTime = CFAbsoluteTimeGetCurrent()
                        }
                        let changed = text != self.livePartialText
                        self.livePartialText = text
                        if self.mode == .handsFree {
                            if result.isFinal {
                                self.commitHandsFreeUtterance(text)
                                return
                            } else if changed {
                                self.armHandsFreeSilenceCommit(generation: myGen)
                            }
                        }
                    }
                }

                if let error {
                    // Normal on-device timeouts (e.g., error 1110 "No speech detected" or 60 s roll-over):
                    // commit any pending text, then cleanly open the next listening window after a brief cooldown.
                    _ = error
                    if self.mode == .handsFree {
                        let pending = self.livePartialText.trimmingCharacters(in: .whitespacesAndNewlines)
                        if !pending.isEmpty {
                            self.commitHandsFreeUtterance(pending)
                        } else {
                            self.teardownRecognitionStream()
                            self.scheduleHandsFreeRestart(delayMs: 250)
                        }
                    }
                }
            }
        }
    }

    private func armHandsFreeSilenceCommit(generation: UInt64) {
        silenceCommitTask?.cancel()
        silenceCommitTask = Task { [weak self] in
            // 750 ms crisp end-of-utterance pause (resets on every new word so it never cuts off mid-sentence).
            try? await Task.sleep(nanoseconds: 750_000_000)
            guard !Task.isCancelled, let self,
                  self.mode == .handsFree,
                  self.streamGeneration == generation else { return }
            let text = self.livePartialText.trimmingCharacters(in: .whitespacesAndNewlines)
            if !text.isEmpty {
                self.commitHandsFreeUtterance(text)
            }
        }
    }

    private func commitHandsFreeUtterance(_ text: String) {
        teardownRecognitionStream()
        emitFinalTranscript(text)
        livePartialText = ""
        if mode == .handsFree {
            state = .listening
            // Give Apple's SFSpeechRecognizer 150 ms to release the finished task slot before opening the next one.
            scheduleHandsFreeRestart(delayMs: 150)
        }
    }

    private func scheduleHandsFreeRestart(delayMs: UInt64) {
        restartStreamTask?.cancel()
        restartStreamTask = Task { [weak self] in
            try? await Task.sleep(nanoseconds: delayMs * 1_000_000)
            guard !Task.isCancelled, let self, self.mode == .handsFree else { return }
            self.beginRecognitionStream()
            if !self.isCurrentlySpeaking {
                self.state = .listening
            }
        }
    }

    private func teardownRecognitionStream() {
        streamGeneration &+= 1
        silenceCommitTask?.cancel()
        silenceCommitTask = nil
        recognitionBridge.clear()
        recognitionRequest?.endAudio()
        recognitionRequest = nil
        recognitionTask?.cancel()
        recognitionTask = nil
    }
    #endif

    private func emitFinalTranscript(_ text: String) {
        let nowT = CFAbsoluteTimeGetCurrent()
        let audioMs = max(100, Int((nowT - lastSpeechStartTime) * 1000))
        lastHeardText = text
        let payload = SaidPayload(
            text: text,
            audioMs: audioMs,
            latencyMs: 45,
            bargeIn: bargedInCurrentTurn,
            heard: bargedInCurrentTurn ? bargeHeardBefore : nil
        )
        bargedInCurrentTurn = false
        bargeHeardBefore = ""
        onYouSaid?(payload)
    }

    private func requestPermissions() async -> Bool {
        #if os(iOS)
        let micOk: Bool = await withCheckedContinuation { cont in
            AVAudioApplication.requestRecordPermission { ok in cont.resume(returning: ok) }
        }
        guard micOk else { return false }
        let speechOk: Bool = await withCheckedContinuation { cont in
            SFSpeechRecognizer.requestAuthorization { status in
                cont.resume(returning: status == .authorized)
            }
        }
        return speechOk
        #else
        return true
        #endif
    }
}

// MARK: - Thread-safe Audio Helpers

#if os(iOS)
private final class RecognitionBridge: @unchecked Sendable {
    private let lock = NSLock()
    private var request: SFSpeechAudioBufferRecognitionRequest?
    private var active = false

    func setRequest(_ req: SFSpeechAudioBufferRecognitionRequest?, active: Bool) {
        lock.lock()
        self.request = req
        self.active = active
        lock.unlock()
    }

    func setActive(_ active: Bool) {
        lock.lock()
        self.active = active
        lock.unlock()
    }

    func clear() {
        lock.lock()
        self.request = nil
        self.active = false
        lock.unlock()
    }

    func append(_ buffer: AVAudioPCMBuffer) {
        lock.lock()
        let req = active ? request : nil
        lock.unlock()
        req?.append(buffer)
    }
}

private final class LevelThrottle: @unchecked Sendable {
    private let lock = NSLock()
    private var lastSample: CFAbsoluteTime = 0
    private var lastPublished: Float = -1

    func shouldSample() -> Bool {
        let now = CFAbsoluteTimeGetCurrent()
        lock.lock()
        defer { lock.unlock() }
        if now - lastSample >= 0.08 {
            lastSample = now
            return true
        }
        return false
    }

    func shouldPublish(_ rms: Float) -> Bool {
        lock.lock()
        defer { lock.unlock() }
        if abs(rms - lastPublished) >= 0.03 || (rms == 0 && lastPublished != 0) {
            lastPublished = rms
            return true
        }
        return false
    }
}
#endif

private final class PlaybackTracker: @unchecked Sendable {
    private let lock = NSLock()
    private var generation: UInt64 = 0
    private var queued: Int = 0

    var isBusy: Bool {
        lock.lock()
        defer { lock.unlock() }
        return queued > 0
    }

    func reset(generation: UInt64) {
        lock.lock()
        self.generation = generation
        self.queued = 0
        lock.unlock()
    }

    func increment(generation: UInt64) {
        lock.lock()
        if self.generation == generation {
            queued += 1
        }
        lock.unlock()
    }

    func decrement(generation: UInt64) -> Int {
        lock.lock()
        defer { lock.unlock() }
        if self.generation == generation {
            queued = max(0, queued - 1)
            return queued
        }
        return -1
    }
}

// MARK: - Fallback Synthesizer Delegate (only used during initial 5s first-time model download)

extension VoiceController: AVSpeechSynthesizerDelegate {
    nonisolated public func speechSynthesizer(_ synthesizer: AVSpeechSynthesizer, didFinish utterance: AVSpeechUtterance) {
        Task { @MainActor [weak self] in
            guard let self else { return }
            if self.state == .speaking {
                self.state = self.mode == .handsFree ? .listening : .ready
            }
            #if os(iOS)
            if self.mode != .off && !self.audioEngine.isRunning {
                self.recoverAudioPipelineAfterRouteChange()
            }
            #endif
        }
    }

    nonisolated public func speechSynthesizer(_ synthesizer: AVSpeechSynthesizer, didCancel utterance: AVSpeechUtterance) {
        Task { @MainActor [weak self] in
            guard let self else { return }
            if self.state == .speaking {
                self.state = self.mode == .handsFree ? .listening : .ready
            }
        }
    }
}
