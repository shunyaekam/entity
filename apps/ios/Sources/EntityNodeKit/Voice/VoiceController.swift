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

/// Real-time on-device voice controller (zero default robotic Siri TTS, zero speaker-to-mic feedback):
/// - **Ear (iOS):** Apple Neural Engine streaming `SFSpeechRecognizer` with domain `contextualStrings`,
///   semantic end-of-turn grace windows, hardware `VoiceProcessingIO` AEC, **hard speaker-echo mute**
///   whenever built-in iPad/iPhone speakers are playing (+ 380 ms room-tail), and echo-similarity filtering.
/// - **Mouth (iOS & macOS):** Exclusively Gradium **Phonon-31M** (`FastStreamingTts`, 80 ms streaming
///   neural frames on ANE). Never falls back to robotic `AVSpeechSynthesizer`.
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
    public private(set) var modelsCachedOnDisk: Bool = false
    public private(set) var ttsEngineStatus: String = "Loading Phonon-31M…"
    public private(set) var sttEngineStatus: String = "Loading Parakeet 0.6B…"
    public private(set) var thinkingCue: String? = nil
    public var isMindThinking: Bool = false
    public var contextualVocabulary: [String] = [
        "Yang-Mills", "Physics-Workbench", "PHYS-0001", "agent system",
        "checkerboard", "lattice", "mass gap", "gauge", "Redshift",
        "Quantivex", "Secondly", "backdesk", "Codex", "Entity",
        "visualization", "3D model", "graph", "diagram", "moodboard"
    ]
    public var voiceName: String = "en_us_Zoey"
    public var useSmartTurn: Bool = true
    public var speakReplies: Bool = true
    public var cacheDirectoryPath: String { Models.fluid.path }

    public var onYouSaid: ((SaidPayload) -> Void)?
    public var onHush: (() -> Void)?

    // System 1 Reflex (on-device Apple Intelligence Talker + instant contextual cues)
    private let talker: Talker? = makeTalker()
    private var thinkingReflexTask: Task<Void, Never>?
    private var thinkingSpokenAckTask: Task<Void, Never>?

    // Shared Audio Engine (AEC mic + 24 kHz Phonon-31M neural playback)
    private let audioEngine = AVAudioEngine()
    private let playerNode = AVAudioPlayerNode()
    private let ttsFormat = AVAudioFormat(standardFormatWithSampleRate: Double(TTS_SR), channels: 1)!
    private var playerAttached = false
    private var micTapInstalled = false

    // Neural TTS (Gradium Phonon-31M streaming 80 ms frames — NEVER falls back to Siri/AVSpeechSynthesizer!)
    private var neuralTts: AnyObject?
    private var ttsLoadTask: Task<Void, Never>?
    // Neural STT (NVIDIA Parakeet TDT 0.6B v3 on ANE — ~80-200 ms final high-accuracy decode)
    private var parakeetStt: Stt?
    private var sttLoadTask: Task<Void, Never>?
    private var speakTask: Task<Void, Never>?
    private var unmuteAfterSpeakTask: Task<Void, Never>?
    private var speakGeneration: UInt64 = 0
    private let playbackState = PlaybackTracker()

    private var lastSpeechStartTime: CFAbsoluteTime = 0
    private var speakStartedAt: CFAbsoluteTime = 0
    private var speakEndedAt: CFAbsoluteTime = 0
    private var bargedInCurrentTurn = false
    private var bargeHeardBefore = ""
    private var isCurrentlySpeaking: Bool {
        playbackState.isBusy || speakTask != nil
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
        #if os(iOS)
        installAudioObservers()
        #endif
        startBackgroundTtsLoad()
        startBackgroundParakeetLoad()
    }

    public func refreshCacheStatus() {
        modelsCachedOnDisk = neuralTts != nil || parakeetStt != nil
    }

    /// Ensure Gradium Phonon-31M and Parakeet TDT 0.6B v3 are loaded and warm. Never blocks live UI.
    public func loadModels() async {
        startBackgroundTtsLoad()
        startBackgroundParakeetLoad()
        await ttsLoadTask?.value
    }

    private func startBackgroundParakeetLoad() {
        if parakeetStt != nil || sttLoadTask != nil { return }
        sttEngineStatus = "Loading Parakeet 0.6B…"
        sttLoadTask = Task { [weak self] in
            do {
                let loaded = try await Stt.load()
                guard let self else { return }
                self.parakeetStt = loaded
                self.modelsCachedOnDisk = true
                self.sttEngineStatus = "Parakeet TDT 0.6B · ANE"
            } catch {
                guard let self else { return }
                self.sttEngineStatus = "Apple ANE (Parakeet offline)"
            }
            self?.sttLoadTask = nil
        }
    }

    private func startBackgroundTtsLoad() {
        guard #available(iOS 18.0, macOS 15.0, *) else {
            ttsEngineStatus = "Phonon requires iOS 18 or later"
            return
        }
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
                self.ttsEngineStatus = "Phonon error: \(error.localizedDescription)"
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

    /// Push-to-talk press: immediately stops speaker playback, unmutes mic, and streams live dictation.
    public func beginPushToTalk() {
        guard mode == .pushToTalk else { return }
        #if os(iOS)
        pttCommitTask?.cancel()
        pttCommitTask = nil
        unmuteAfterSpeakTask?.cancel()
        unmuteAfterSpeakTask = nil
        recognitionBridge.setSpeakingMuted(false)
        #endif
        isPushToTalkPressed = true
        livePartialText = ""
        bargedInCurrentTurn = false
        bargeHeardBefore = ""
        if isCurrentlySpeaking {
            bargeHeardBefore = estimatedHeardBefore()
            bargedInCurrentTurn = true
            stopPlaybackNow(resumeListening: false)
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

    /// Push-to-talk release: commits live text immediately (< 120 ms).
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

    /// Speak a `mind.said` reply exclusively via Gradium Phonon-31M (never robotic default TTS).
    public func speak(_ text: String) {
        let clean = text.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !clean.isEmpty, speakReplies else { return }
        lastSpokenText = clean
        stopPlaybackNow(resumeListening: false)

        speakGeneration &+= 1
        let gen = speakGeneration
        let chosenVoice = voiceName

        // Gate mic immediately when playing through built-in speakers so audio can NEVER feed back into STT!
        #if os(iOS)
        let usingSpeakers = !isHeadphonesOutput()
        if usingSpeakers && mode == .handsFree {
            unmuteAfterSpeakTask?.cancel()
            unmuteAfterSpeakTask = nil
            recognitionBridge.setSpeakingMuted(true)
            teardownRecognitionStream()
            livePartialText = ""
        }
        #endif

        speakTask = Task { [weak self] in
            guard let self else { return }
            // If Phonon-31M is still warming up on very first launch, wait for it — NEVER fall back to Siri!
            if self.neuralTts == nil {
                self.startBackgroundTtsLoad()
                await self.ttsLoadTask?.value
            }
            guard #available(iOS 18.0, macOS 15.0, *), !Task.isCancelled, self.speakGeneration == gen, let tts = self.neuralTts as? FastStreamingTts else {
                self.finishSpeakingIfIdle(generation: gen)
                return
            }
            do {
                try self.startAudioEngine(withMic: self.mode != .off)
            } catch {
                self.finishSpeakingIfIdle(generation: gen)
                return
            }

            self.playbackState.reset(generation: gen)
            if !self.playerNode.isPlaying { self.playerNode.play() }
            self.speakStartedAt = CFAbsoluteTimeGetCurrent()
            self.state = .speaking

            var scheduledAny = false
            do {
                let frames = try await tts.stream(clean, voice: chosenVoice)
                for try await samples in frames {
                    if Task.isCancelled || self.speakGeneration != gen { break }
                    scheduledAny = true
                    self.schedulePcmFrame(samples, generation: gen)
                }
            } catch {}

            guard self.speakGeneration == gen else { return }
            self.speakTask = nil
            if !scheduledAny || !self.playbackState.isBusy {
                self.finishSpeakingIfIdle(generation: gen)
            }
        }
    }

    /// Immediate barge-in / hush (`face.hush` or tap HUSH). Immediately unmutes mic and resumes listening.
    public func hush(notifyCore: Bool = true) {
        cancelThinkingReflex()
        let wasSpeaking = isCurrentlySpeaking
        stopPlaybackNow(resumeListening: true)
        if wasSpeaking && notifyCore {
            onHush?()
        }
        if state == .speaking {
            state = mode == .handsFree ? .listening : .ready
        }
    }

    // MARK: - System 1 Reflex (Instant visual cue + 1.5s Phonon-31M ack for long System 2 builds)

    public func startThinkingReflex(for utterance: String) {
        cancelThinkingReflex()
        let clean = utterance.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !clean.isEmpty else { return }

        let initialCue = Self.quickThinkingLabel(for: clean)
        thinkingCue = initialCue

        if let talker {
            thinkingReflexTask = Task { [weak self] in
                if let ack = await talker.ack(for: clean), !Task.isCancelled {
                    self?.thinkingCue = ack
                }
            }
        }

        if speakReplies && !Self.isSmallTalkOrTrivial(clean) {
            thinkingSpokenAckTask = Task { [weak self] in
                try? await Task.sleep(nanoseconds: 1_600_000_000)
                guard !Task.isCancelled, let self, self.isMindThinking, !self.isCurrentlySpeaking, self.neuralTts != nil else { return }
                let spoken = self.thinkingCue ?? initialCue
                self.speakReflexAck(spoken)
            }
        }
    }

    public func cancelThinkingReflex() {
        thinkingReflexTask?.cancel()
        thinkingReflexTask = nil
        thinkingSpokenAckTask?.cancel()
        thinkingSpokenAckTask = nil
        thinkingCue = nil
    }

    private func speakReflexAck(_ phrase: String) {
        let clean = phrase.trimmingCharacters(in: .whitespacesAndNewlines)
        guard #available(iOS 18.0, macOS 15.0, *), !clean.isEmpty, let tts = neuralTts as? FastStreamingTts else { return }
        do {
            try startAudioEngine(withMic: mode != .off)
        } catch {
            return
        }
        #if os(iOS)
        if !isHeadphonesOutput() && mode == .handsFree {
            unmuteAfterSpeakTask?.cancel()
            unmuteAfterSpeakTask = nil
            recognitionBridge.setSpeakingMuted(true)
            teardownRecognitionStream()
            livePartialText = ""
        }
        #endif
        speakGeneration &+= 1
        let gen = speakGeneration
        let chosenVoice = voiceName
        playbackState.reset(generation: gen)
        if !playerNode.isPlaying { playerNode.play() }
        speakStartedAt = CFAbsoluteTimeGetCurrent()
        speakTask = Task { [weak self] in
            guard let self else { return }
            var scheduled = false
            do {
                let frames = try await tts.stream(clean, voice: chosenVoice)
                for try await samples in frames {
                    if Task.isCancelled || self.speakGeneration != gen { break }
                    scheduled = true
                    self.schedulePcmFrame(samples, generation: gen)
                }
            } catch {}
            guard self.speakGeneration == gen else { return }
            self.speakTask = nil
            if !scheduled || !self.playbackState.isBusy {
                self.finishSpeakingIfIdle(generation: gen)
            }
        }
    }

    private static func quickThinkingLabel(for text: String) -> String {
        let lower = text.lowercased()
        if lower.contains("3d") || lower.contains("3-d") || lower.contains("model") || lower.contains("visual") || lower.contains("diagram") || lower.contains("map") || lower.contains("chart") || lower.contains("graph") {
            return "Building that visual."
        }
        if lower.contains("photo") || lower.contains("picture") || lower.contains("image") {
            return "Pulling up photos."
        }
        if lower.contains("document") || lower.contains("pdf") || lower.contains("file") || lower.contains("note") {
            return "Checking your files."
        }
        if lower.contains("search") || lower.contains("find") || lower.contains("look up") || lower.contains("latest") {
            return "Looking that up."
        }
        if lower.contains("code") || lower.contains("fix") || lower.contains("build") || lower.contains("run") {
            return "Working on it."
        }
        return "Thinking…"
    }

    private static func isSmallTalkOrTrivial(_ text: String) -> Bool {
        let words = text.lowercased().split { !$0.isLetter && !$0.isNumber }
        if words.count <= 2 {
            let trivial: Set<String> = ["ok", "okay", "yeah", "yes", "no", "cool", "nice", "thanks", "hi", "hey", "hello", "um", "uh", "hmm", "wait", "stop"]
            return words.allSatisfy { trivial.contains(String($0)) }
        }
        return false
    }

    public func stopAudioPipeline() {
        stopPlaybackNow(resumeListening: false)
        isPushToTalkPressed = false
        livePartialText = ""
        audioLevel = 0
        #if os(iOS)
        pttCommitTask?.cancel()
        pttCommitTask = nil
        restartStreamTask?.cancel()
        restartStreamTask = nil
        unmuteAfterSpeakTask?.cancel()
        unmuteAfterSpeakTask = nil
        recognitionBridge.setSpeakingMuted(false)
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
        speakEndedAt = CFAbsoluteTimeGetCurrent()
        if state == .speaking {
            state = mode == .handsFree ? .listening : .ready
        }
        #if os(iOS)
        // After playback finishes on built-in speakers, wait 380 ms for acoustic room tail to decay
        // before unmuting the mic and opening a fresh recognition stream.
        if mode == .handsFree && recognitionBridge.isSpeakingMuted {
            unmuteAfterSpeakTask?.cancel()
            unmuteAfterSpeakTask = Task { [weak self] in
                try? await Task.sleep(nanoseconds: 380_000_000)
                guard !Task.isCancelled, let self, self.mode == .handsFree, !self.isCurrentlySpeaking else { return }
                self.recognitionBridge.setSpeakingMuted(false)
                self.beginRecognitionStream()
                self.state = .listening
            }
        }
        #endif
    }

    private func stopPlaybackNow(resumeListening: Bool) {
        speakGeneration &+= 1
        speakTask?.cancel()
        speakTask = nil
        unmuteAfterSpeakTask?.cancel()
        unmuteAfterSpeakTask = nil
        playbackState.reset(generation: speakGeneration)
        if playerAttached {
            playerNode.stop()
            if audioEngine.isRunning {
                playerNode.play()
            }
        }
        #if os(iOS)
        if resumeListening && mode == .handsFree {
            recognitionBridge.setSpeakingMuted(false)
            if recognitionTask == nil {
                scheduleHandsFreeRestart(delayMs: 120)
            }
        }
        #endif
    }

    #if os(iOS)
    /// True when audio is routed to headphones/AirPods/Bluetooth where full-duplex speaker bleed cannot occur.
    private func isHeadphonesOutput() -> Bool {
        let outputs = AVAudioSession.sharedInstance().currentRoute.outputs
        return outputs.contains { out in
            switch out.portType {
            case .headphones, .bluetoothA2DP, .bluetoothHFP, .bluetoothLE, .usbAudio, .carAudio:
                return true
            default:
                return false
            }
        }
    }
    #endif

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
            try session.setPreferredIOBufferDuration(0.01)
        } else {
            try session.setCategory(.playback, mode: .voicePrompt, options: [.mixWithOthers])
        }
        try session.setActive(true, options: .notifyOthersOnDeactivation)
        #endif

        if withMic {
            let input = audioEngine.inputNode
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
            let monoFmt = AVAudioFormat(standardFormatWithSampleRate: inFmt.sampleRate, channels: 1)!
            let bridge = recognitionBridge
            let levelThrottle = LevelThrottle()

            input.removeTap(onBus: 0)
            input.installTap(onBus: 0, bufferSize: 512, format: inFmt) { [weak self] buffer, _ in
                guard let ch0 = buffer.floatChannelData?[0] else { return }
                let n = Int(buffer.frameLength)
                guard n > 0 else { return }

                if inFmt.channelCount == 1 {
                    bridge.append(buffer)
                } else if let monoBuf = AVAudioPCMBuffer(pcmFormat: monoFmt, frameCapacity: buffer.frameLength),
                          let dst = monoBuf.floatChannelData?[0] {
                    monoBuf.frameLength = buffer.frameLength
                    dst.update(from: ch0, count: n)
                    bridge.append(monoBuf)
                }

                if levelThrottle.shouldSample() {
                    var sum: Float = 0
                    var i = 0
                    while i < n {
                        let v = ch0[i]
                        sum += v * v
                        i += 4
                    }
                    let rms = bridge.isSpeakingMuted ? 0 : min(1.0, sqrtf(sum / Float(max(1, n / 4))) * 6.0)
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
            if mode == .handsFree && !recognitionBridge.isSpeakingMuted {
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
        req.contextualStrings = contextualVocabulary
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
                guard let self, self.streamGeneration == myGen else { return }

                if let result {
                    let text = result.bestTranscription.formattedString
                        .trimmingCharacters(in: .whitespacesAndNewlines)
                    if !text.isEmpty {
                        // Drop residual self-echo if ASR ever catches words from the assistant's own reply.
                        let withinTail = (CFAbsoluteTimeGetCurrent() - self.speakEndedAt) < 1.8
                        if (self.isCurrentlySpeaking || withinTail) && Self.isLikelySelfEcho(text, spoken: self.lastSpokenText) {
                            return
                        }
                        if self.isCurrentlySpeaking && (text.count >= 6 || text.contains(" ")) {
                            self.bargeHeardBefore = self.estimatedHeardBefore()
                            self.bargedInCurrentTurn = true
                            self.stopPlaybackNow(resumeListening: false)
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

                if error != nil, self.mode == .handsFree, !self.recognitionBridge.isSpeakingMuted {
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

    private func armHandsFreeSilenceCommit(generation: UInt64) {
        silenceCommitTask?.cancel()
        let currentText = livePartialText.trimmingCharacters(in: .whitespacesAndNewlines)
        let delayMs = Self.endOfTurnDelayMs(for: currentText)
        silenceCommitTask = Task { [weak self] in
            try? await Task.sleep(nanoseconds: delayMs * 1_000_000)
            guard !Task.isCancelled, let self,
                  self.mode == .handsFree,
                  self.streamGeneration == generation else { return }
            let text = self.livePartialText.trimmingCharacters(in: .whitespacesAndNewlines)
            if !text.isEmpty {
                if self.isMindThinking && Self.isPureFiller(text) {
                    self.livePartialText = ""
                    self.teardownRecognitionStream()
                    self.scheduleHandsFreeRestart(delayMs: 150)
                    return
                }
                self.commitHandsFreeUtterance(text)
            }
        }
    }

    private static func isLikelySelfEcho(_ heard: String, spoken: String) -> Bool {
        let hWords = heard.lowercased().split { !$0.isLetter && !$0.isNumber }.map(String.init)
        let sWords = Set(spoken.lowercased().split { !$0.isLetter && !$0.isNumber }.map(String.init))
        guard !hWords.isEmpty, !sWords.isEmpty else { return false }
        let overlap = hWords.filter { sWords.contains($0) }.count
        return Double(overlap) / Double(hWords.count) >= 0.6
    }

    private static func endOfTurnDelayMs(for text: String) -> UInt64 {
        let cleaned = text.trimmingCharacters(in: .whitespacesAndNewlines)
        let words = cleaned.lowercased()
            .split { !$0.isLetter && !$0.isNumber && $0 != "'" }
            .map(String.init)
        guard let last = words.last else { return 850 }

        let incompleteEndings: Set<String> = [
            "like", "uh", "um", "hmm", "so", "well", "ok", "okay", "wait", "actually",
            "basically", "maybe", "just", "and", "or", "but", "because", "if", "when",
            "the", "a", "an", "of", "to", "for", "with", "about", "into", "from", "on", "in", "at",
            "my", "our", "your", "his", "her", "their", "its", "this", "that", "these", "those",
            "is", "are", "was", "were", "do", "does", "did", "have", "has", "had", "be", "being", "been",
            "can", "could", "would", "should", "will", "might", "sort", "kind", "type", "how", "what", "why", "where"
        ]
        if incompleteEndings.contains(last) { return 1_850 }
        let lower = cleaned.lowercased().trimmingCharacters(in: .punctuationCharacters)
        let incompleteStarts = ["can you", "could you", "would you", "i want", "i think", "you know", "not like", "some sort", "kind of", "sort of"]
        if words.count <= 3 && incompleteStarts.contains(where: { lower.hasSuffix($0) || lower == $0 }) {
            return 1_850
        }
        if words.count == 1 && isPureFiller(cleaned) { return 1_900 }
        return 800
    }

    private static func isPureFiller(_ text: String) -> Bool {
        let words = text.lowercased().split { !$0.isLetter && !$0.isNumber }.map(String.init)
        guard !words.isEmpty && words.count <= 2 else { return false }
        let fillers: Set<String> = ["ok", "okay", "um", "uh", "hmm", "hm", "uhh", "umm", "yeah", "yep", "mhm"]
        return words.allSatisfy { fillers.contains($0) }
    }

    private func commitHandsFreeUtterance(_ text: String) {
        let captured = recognitionBridge.drainAudio16k()
        teardownRecognitionStream()
        livePartialText = ""
        if let stt = parakeetStt, captured.count >= SR / 4 {
            state = .transcribing
            Task { [weak self] in
                guard let self else { return }
                let refined = (try? await stt.transcribe(captured))?.trimmingCharacters(in: .whitespacesAndNewlines)
                let finalText = (refined?.isEmpty == false) ? refined! : text
                self.emitFinalTranscript(finalText)
                if self.mode == .handsFree && !self.recognitionBridge.isSpeakingMuted {
                    self.state = .listening
                    self.scheduleHandsFreeRestart(delayMs: 120)
                }
            }
        } else {
            emitFinalTranscript(text)
            if mode == .handsFree && !recognitionBridge.isSpeakingMuted {
                state = .listening
                scheduleHandsFreeRestart(delayMs: 150)
            }
        }
    }

    private func scheduleHandsFreeRestart(delayMs: UInt64) {
        restartStreamTask?.cancel()
        restartStreamTask = Task { [weak self] in
            try? await Task.sleep(nanoseconds: delayMs * 1_000_000)
            guard !Task.isCancelled, let self, self.mode == .handsFree, !self.recognitionBridge.isSpeakingMuted else { return }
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

    private func estimatedHeardBefore() -> String {
        let elapsed = max(0, CFAbsoluteTimeGetCurrent() - speakStartedAt)
        let words = lastSpokenText.split(whereSeparator: \.isWhitespace)
        guard !words.isEmpty else { return "" }
        let count = Int(elapsed * 2.8)
        guard count > 0 else { return "" }
        return words.prefix(min(words.count, count)).joined(separator: " ")
    }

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
    private var speakingMuted = false
    private var pcm16k: [Float] = []
    private let maxSamples16k = SR * 25  // 25 s cap

    var isSpeakingMuted: Bool {
        lock.lock()
        defer { lock.unlock() }
        return speakingMuted
    }

    func setSpeakingMuted(_ muted: Bool) {
        lock.lock()
        self.speakingMuted = muted
        if muted { self.pcm16k.removeAll(keepingCapacity: true) }
        lock.unlock()
    }

    func setRequest(_ req: SFSpeechAudioBufferRecognitionRequest?, active: Bool) {
        lock.lock()
        self.request = req
        self.active = active
        self.pcm16k.removeAll(keepingCapacity: true)
        lock.unlock()
    }

    func setActive(_ active: Bool) {
        lock.lock()
        self.active = active
        lock.unlock()
    }

    func drainAudio16k() -> [Float] {
        lock.lock()
        let out = pcm16k
        pcm16k.removeAll(keepingCapacity: true)
        lock.unlock()
        return out
    }

    func clear() {
        lock.lock()
        self.request = nil
        self.active = false
        self.pcm16k.removeAll(keepingCapacity: true)
        lock.unlock()
    }

    func append(_ buffer: AVAudioPCMBuffer) {
        lock.lock()
        let ok = active && !speakingMuted
        let req = ok ? request : nil
        if ok, let ch = buffer.floatChannelData?[0] {
            let n = Int(buffer.frameLength)
            let inRate = buffer.format.sampleRate
            if n > 0 && inRate > 0 && pcm16k.count < maxSamples16k {
                let ratio = inRate / Double(SR)
                let outN = min(maxSamples16k - pcm16k.count, Int(Double(n) / ratio))
                if outN > 0 {
                    pcm16k.reserveCapacity(pcm16k.count + outN)
                    for i in 0..<outN {
                        let idx = min(n - 1, Int(Double(i) * ratio))
                        pcm16k.append(ch[idx])
                    }
                }
            }
        }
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
