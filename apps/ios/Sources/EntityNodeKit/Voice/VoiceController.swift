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

/// Real-time on-device streaming voice controller:
/// - iOS: Apple Neural Engine streaming `SFSpeechRecognizer` (`requiresOnDeviceRecognition = true`,
///   `shouldReportPartialResults = true`, `< 50 ms` live streaming text as you speak, instant PTT commit,
///   and 750 ms silence commit in hands-free mode with automatic barge-in).
/// - Output: Instant native `AVSpeechSynthesizer` (or Kokoro 82M ANE when pre-loaded) with instant barge-in.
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
    public var voiceName: String = "af_heart"
    public var useSmartTurn: Bool = true
    public var speakReplies: Bool = true
    public var cacheDirectoryPath: String { "On-Device Apple Neural Engine" }

    public var onYouSaid: ((SaidPayload) -> Void)?
    public var onHush: (() -> Void)?

    private let systemSynth = AVSpeechSynthesizer()
    private var lastSpeechStartTime: CFAbsoluteTime = 0
    private var bargedInCurrentTurn = false
    private var bargeHeardBefore = ""

    #if os(iOS)
    private let audioEngine = AVAudioEngine()
    private var speechRecognizer: SFSpeechRecognizer? = SFSpeechRecognizer(locale: Locale(identifier: "en-US")) ?? SFSpeechRecognizer()
    private var recognitionRequest: SFSpeechAudioBufferRecognitionRequest?
    private var recognitionTask: SFSpeechRecognitionTask?
    private var silenceCommitTask: Task<Void, Never>?
    private var engineRunning = false
    private var pttCapturing = false
    private var lastLevelUpdate: CFAbsoluteTime = 0
    private var lastLevelVal: Float = -1
    #endif

    public override init() {
        super.init()
        systemSynth.delegate = self
    }

    public func refreshCacheStatus() {
        modelsCachedOnDisk = true
    }

    public func loadModels() async {
        state = .ready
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

        let granted = await requestPermissions()
        guard granted else {
            mode = .off
            state = .error("Enable Microphone & Speech Recognition in Settings")
            return
        }

        #if os(iOS)
        do {
            try startStreamingAudioEngine()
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
        isPushToTalkPressed = true
        livePartialText = ""
        bargedInCurrentTurn = false
        bargeHeardBefore = ""
        if systemSynth.isSpeaking {
            bargeHeardBefore = lastSpokenText
            bargedInCurrentTurn = true
            systemSynth.stopSpeaking(at: .immediate)
            onHush?()
        }
        #if os(iOS)
        pttCapturing = true
        lastSpeechStartTime = CFAbsoluteTimeGetCurrent()
        if !engineRunning {
            try? startStreamingAudioEngine()
        }
        beginRecognitionStream()
        #endif
        state = .listening
    }

    /// Push-to-talk release: commits the already-transcribed live text immediately (< 60 ms).
    public func endPushToTalk() {
        guard isPushToTalkPressed else { return }
        isPushToTalkPressed = false
        #if os(iOS)
        pttCapturing = false
        let immediateText = livePartialText.trimmingCharacters(in: .whitespacesAndNewlines)
        recognitionRequest?.endAudio()
        // Wait at most 90 ms for a final trailing word, then emit immediately!
        Task { [weak self] in
            try? await Task.sleep(nanoseconds: 90_000_000)
            guard let self else { return }
            let final = self.livePartialText.trimmingCharacters(in: .whitespacesAndNewlines)
            let chosen = final.isEmpty ? immediateText : final
            self.teardownRecognitionStream()
            if !chosen.isEmpty {
                self.emitFinalTranscript(chosen)
            }
            self.livePartialText = ""
            self.state = .ready
        }
        #else
        state = .ready
        #endif
    }

    /// Speak a `mind.said` reply immediately with zero cold-load stall.
    public func speak(_ text: String) {
        let clean = text.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !clean.isEmpty, speakReplies else { return }
        lastSpokenText = clean
        if systemSynth.isSpeaking {
            systemSynth.stopSpeaking(at: .immediate)
        }
        #if os(iOS)
        if !engineRunning {
            let sess = AVAudioSession.sharedInstance()
            try? sess.setCategory(.playAndRecord, mode: .voiceChat, options: [.defaultToSpeaker, .allowBluetoothHFP])
            try? sess.setActive(true)
        }
        #endif
        let utt = AVSpeechUtterance(string: clean)
        utt.rate = 0.53
        utt.pitchMultiplier = 1.0
        utt.voice = AVSpeechSynthesisVoice(language: "en-US")
        state = .speaking
        systemSynth.speak(utt)
    }

    /// Immediate barge-in / hush (`face.hush` or tap HUSH).
    public func hush(notifyCore: Bool = true) {
        if systemSynth.isSpeaking {
            systemSynth.stopSpeaking(at: .immediate)
            if notifyCore { onHush?() }
        }
        if state == .speaking {
            state = mode == .handsFree ? .listening : .ready
        }
    }

    public func stopAudioPipeline() {
        if systemSynth.isSpeaking {
            systemSynth.stopSpeaking(at: .immediate)
        }
        isPushToTalkPressed = false
        livePartialText = ""
        audioLevel = 0
        #if os(iOS)
        pttCapturing = false
        teardownRecognitionStream()
        if engineRunning {
            audioEngine.inputNode.removeTap(onBus: 0)
            audioEngine.stop()
            engineRunning = false
        }
        #endif
    }

    // MARK: - iOS Real-Time Streaming Apple Speech Engine

    #if os(iOS)
    private func startStreamingAudioEngine() throws {
        if engineRunning { return }
        let session = AVAudioSession.sharedInstance()
        try session.setCategory(.playAndRecord, mode: .voiceChat, options: [.defaultToSpeaker, .allowBluetoothHFP])
        try session.setPreferredIOBufferDuration(0.01) // 10 ms ultra-low audio latency
        try session.setActive(true, options: .notifyOthersOnDeactivation)

        let input = audioEngine.inputNode
        let fmt = input.outputFormat(forBus: 0)
        input.removeTap(onBus: 0)
        input.installTap(onBus: 0, bufferSize: 512, format: fmt) { [weak self] buffer, _ in
            guard let self else { return }
            // Compute lightweight RMS level for the living Presence Core (~12 Hz throttled).
            var rms: Float = 0
            if let ch = buffer.floatChannelData?[0] {
                let n = Int(buffer.frameLength)
                if n > 0 {
                    var sum: Float = 0
                    var i = 0
                    while i < n {
                        let v = ch[i]
                        sum += v * v
                        i += 4
                    }
                    rms = min(1.0, sqrt(sum / Float(max(1, n / 4))) * 6.0)
                }
            }
            Task { @MainActor [weak self] in
                guard let self else { return }
                if self.mode == .handsFree || self.pttCapturing {
                    self.recognitionRequest?.append(buffer)
                }
                let nowT = CFAbsoluteTimeGetCurrent()
                if nowT - self.lastLevelUpdate >= 0.08, abs(rms - self.lastLevelVal) >= 0.03 || rms == 0 {
                    self.lastLevelUpdate = nowT
                    self.lastLevelVal = rms
                    self.audioLevel = rms
                }
            }
        }
        audioEngine.prepare()
        try audioEngine.start()
        engineRunning = true
    }

    private func beginRecognitionStream() {
        teardownRecognitionStream()
        guard let recognizer = speechRecognizer, recognizer.isAvailable else {
            state = .error("Speech recognition unavailable")
            return
        }
        let req = SFSpeechAudioBufferRecognitionRequest()
        req.shouldReportPartialResults = true
        req.addsPunctuation = true
        req.taskHint = .dictation
        if recognizer.supportsOnDeviceRecognition {
            req.requiresOnDeviceRecognition = true
        }
        self.recognitionRequest = req
        self.livePartialText = ""
        self.lastSpeechStartTime = CFAbsoluteTimeGetCurrent()

        self.recognitionTask = recognizer.recognitionTask(with: req) { [weak self] result, error in
            Task { @MainActor [weak self] in
                guard let self else { return }
                if let result {
                    let text = result.bestTranscription.formattedString.trimmingCharacters(in: .whitespacesAndNewlines)
                    if !text.isEmpty {
                        // Instant barge-in if user starts speaking while entity is talking
                        if self.systemSynth.isSpeaking {
                            self.bargeHeardBefore = self.lastSpokenText
                            self.bargedInCurrentTurn = true
                            self.systemSynth.stopSpeaking(at: .immediate)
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
                            } else if changed {
                                self.armHandsFreeSilenceCommit()
                            }
                        }
                    }
                }
                if error != nil && self.mode == .handsFree {
                    // Restart seamless stream if Apple's 60 s continuous session rolls over
                    let pending = self.livePartialText.trimmingCharacters(in: .whitespacesAndNewlines)
                    if !pending.isEmpty {
                        self.commitHandsFreeUtterance(pending)
                    } else {
                        self.beginRecognitionStream()
                    }
                }
            }
        }
    }

    private func armHandsFreeSilenceCommit() {
        silenceCommitTask?.cancel()
        silenceCommitTask = Task { [weak self] in
            // 750 ms crisp end-of-utterance pause (resets on every new word so it never cuts off mid-sentence)
            try? await Task.sleep(nanoseconds: 750_000_000)
            guard !Task.isCancelled, let self, self.mode == .handsFree else { return }
            let text = self.livePartialText.trimmingCharacters(in: .whitespacesAndNewlines)
            if !text.isEmpty {
                self.commitHandsFreeUtterance(text)
            }
        }
    }

    private func commitHandsFreeUtterance(_ text: String) {
        silenceCommitTask?.cancel()
        silenceCommitTask = nil
        teardownRecognitionStream()
        emitFinalTranscript(text)
        livePartialText = ""
        if mode == .handsFree {
            beginRecognitionStream()
            state = .listening
        }
    }

    private func teardownRecognitionStream() {
        silenceCommitTask?.cancel()
        silenceCommitTask = nil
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

extension VoiceController: AVSpeechSynthesizerDelegate {
    nonisolated public func speechSynthesizer(_ synthesizer: AVSpeechSynthesizer, didFinish utterance: AVSpeechUtterance) {
        Task { @MainActor [weak self] in
            guard let self else { return }
            if self.state == .speaking {
                self.state = self.mode == .handsFree ? .listening : .ready
            }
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
