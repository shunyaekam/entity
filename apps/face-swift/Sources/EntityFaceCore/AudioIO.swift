// Speakers and mic with optional split macOS output routing & dual-stage AEC3.
// Supports:
//   - Dedicated macOS output device (`--output-device aux` -> External Headphones / TECH1 RAGE AUX)
//     while normal macOS audio (YouTube, Chrome, Spotify) stays on MacBook Pro Speakers!
//   - Dual-Stage Cascaded WebRTC M156 AEC3:
//       Stage 1: Self-excluding CoreAudio Process Tap (`SystemAudioTap(excludeSelf: true)`) cancels
//                MacBook Pro Speakers (YouTube/music/Chrome) using its own impulse response.
//       Stage 2: `outEngine.mainMixerNode` cancels Entity's own TTS on the AUX speaker using its
//                own independent impulse response + Wiener NS.
//   - Five AEC modes: `.aec3`, `.localvqe`, `.speex`, `.vpio` (iOS/AirPods), `.off`.
import AVFoundation
import FluidAudio
import Foundation
#if os(macOS)
import AudioToolbox
import CoreAudio
#endif

public final class AudioIO: Sink {
    private let outEngine = AVAudioEngine()
    private let inEngine: AVAudioEngine?  // Separate capture engine on macOS when not using VPIO, enabling independent AUX output!
    private let player = AVAudioPlayerNode()
    private let fmt24 = AVAudioFormat(standardFormatWithSampleRate: Double(TTS_SR), channels: 1)!
    private let fmt16 = AVAudioFormat(standardFormatWithSampleRate: Double(SR), channels: 1)!
    private let lock = NSLock()
    private var gen = 0, queued = 0, playedN = 0
    private var bufLens: [Int] = []
    private var anchorPlayerSample: AVAudioFramePosition? = nil
    private var utteranceStartPlayed = 0
    private var lastReportedPlayed = 0
    private var cachedLatencySamples = 0
    private var acc: [Float] = []
    private let emitLock = NSLock()
    private var cont: AsyncStream<[Float]>.Continuation?
    private let hasMic: Bool
    private var aec3: WebRtcAec3?
    private var speexAec: SpeexAec?
    private var localVqeAec: LocalVqeAec?
    private var mixerTapInstalled = false
    #if os(macOS)
    private var sysTap: AnyObject?  // SystemAudioTap on macOS 14.2+
    #endif
    /// True when macOS CoreAudio Process Tap is feeding external system playback (YouTube, Chrome, Spotify) into Stage 1 AEC.
    public private(set) var sysAecActive: Bool = false
    /// Human-readable active output device name (e.g. "External Headphones" or "default").
    public private(set) var activeOutputDevice: String = "default"
    /// Active AEC mode after initialization.
    public private(set) var activeAecMode: AecMode
    /// 1-pole high-pass filter state (140 Hz @ 24 kHz) to keep cheap mini-speakers crisp & clear.
    private var hpPrevIn: Float = 0
    private var hpPrevOut: Float = 0
    /// Optional RMS level callback (0...1) per mic block for waveform meters.
    public var onLevel: ((Float) -> Void)?
    /// Optional real-time TTS playback RMS callback (0...1) while Entity is actively speaking (~47 Hz).
    public var onTtsLevel: ((Float) -> Void)?
    /// Called when macOS/iOS changes the audio hardware route (e.g. AUX/BT plugged or unplugged).
    public var onConfigChange: (() -> Void)?
    private var configObservers: [NSObjectProtocol] = []

    /// Far-end RMS (max of Entity TTS ref and external macOS system audio ref) for double-talk gating.
    public var currentRefRms: Float {
        let primary = aec3?.recentRefRms ?? localVqeAec?.recentRefRms ?? speexAec?.recentRefRms ?? 0
        let sys = aec3?.recentSysRefRms ?? localVqeAec?.recentSysRefRms ?? speexAec?.recentSysRefRms ?? 0
        return max(primary, sys)
    }
    public var currentTtsRefRms: Float {
        aec3?.recentRefRms ?? localVqeAec?.recentRefRms ?? speexAec?.recentRefRms ?? 0
    }
    public var currentSysRefRms: Float {
        aec3?.recentSysRefRms ?? localVqeAec?.recentSysRefRms ?? speexAec?.recentSysRefRms ?? 0
    }
    public var currentErleDb: Float { aec3?.lastErleDb ?? 0 }
    /// 32 ms blocks of 16 kHz mono mic audio. Empty stream without the mic.
    public private(set) var blocks: AsyncStream<[Float]>!

    public convenience init(mic: Bool, aec: Bool = true) throws {
        #if os(iOS)
        try self.init(mic: mic, aecMode: aec ? .vpio : .off)
        #else
        try self.init(mic: mic, aecMode: aec ? .aec3 : .off)
        #endif
    }

    public init(
        mic: Bool,
        aecMode: AecMode,
        sysAec: Bool = true,
        outputDevice: String? = nil,
        localVqe: (manager: LocalVqeManager, stream: LocalVqeStream)? = nil
    ) throws {
        self.hasMic = mic
        self.activeAecMode = mic ? aecMode : .off
        #if os(macOS)
        let splitEngines = mic && aecMode != .vpio
        self.inEngine = splitEngines ? AVAudioEngine() : nil
        #else
        self.inEngine = nil
        #endif
        blocks = AsyncStream { cont = $0 }

        #if os(iOS)
        let session = AVAudioSession.sharedInstance()
        if mic {
            try session.setCategory(.playAndRecord, mode: .voiceChat, options: [.defaultToSpeaker, .allowBluetoothHFP, .mixWithOthers])
        } else {
            try session.setCategory(.playback, mode: .voicePrompt, options: [.mixWithOthers])
        }
        try session.setPreferredIOBufferDuration(0.01)
        try session.setActive(true)
        #endif

        // Bind playback engine to a dedicated output device on macOS (e.g. External Headphones / AUX)
        // while keeping macOS system default audio on MacBook Pro Speakers!
        #if os(macOS)
        if let req = outputDevice?.trimmingCharacters(in: .whitespacesAndNewlines),
           !req.isEmpty, req.lowercased() != "default", req.lowercased() != "system" {
            if let dev = AudioDeviceRouter.findOutputDevice(matching: req),
               let au = outEngine.outputNode.audioUnit {
                var devID = dev.id
                let err = AudioUnitSetProperty(
                    au,
                    kAudioOutputUnitProperty_CurrentDevice,
                    kAudioUnitScope_Global,
                    0,
                    &devID,
                    UInt32(MemoryLayout<AudioDeviceID>.size)
                )
                if err == noErr {
                    self.activeOutputDevice = dev.name
                } else {
                    log("failed to bind output device '\(dev.name)' (OSStatus \(err)); using system default")
                }
            } else {
                log("output device '\(req)' not connected; using system default")
            }
        }
        #endif

        let capEngine = self.inEngine ?? outEngine

        if mic && aecMode == .vpio {
            let input = capEngine.inputNode
            try input.setVoiceProcessingEnabled(true)
            input.voiceProcessingOtherAudioDuckingConfiguration = .init(enableAdvancedDucking: false, duckingLevel: .min)
        }

        outEngine.attach(player)
        outEngine.connect(player, to: outEngine.mainMixerNode, format: fmt24)

        if mic {
            let input = capEngine.inputNode
            let inFmt = input.outputFormat(forBus: 0)
            let mixFmt = outEngine.mainMixerNode.outputFormat(forBus: 0)

            // Resolve requested software AEC with graceful fallback chain: aec3 -> speex -> off
            var chosen = aecMode
            if chosen == .localvqe {
                if let lv = localVqe {
                    let vqe = LocalVqeAec(hardwareRate: inFmt.sampleRate, manager: lv.manager, stream: lv.stream) { [weak self] clean in
                        self?.emitBlocks(clean)
                    }
                    self.localVqeAec = vqe
                } else {
                    log("localvqe unavailable; falling back to aec3")
                    chosen = .aec3
                }
            }
            if chosen == .aec3 {
                if let a = WebRtcAec3(hardwareRate: inFmt.sampleRate) {
                    self.aec3 = a
                } else {
                    log("libentity_aec3 unavailable; falling back to speex")
                    chosen = .speex
                }
            }
            if chosen == .speex {
                if let s = SpeexAec(hardwareRate: inFmt.sampleRate) {
                    self.speexAec = s
                } else {
                    log("speexdsp unavailable; falling back to gated mic")
                    chosen = .off
                }
            }
            self.activeAecMode = chosen

            let usingSoftAec = (self.aec3 != nil || self.localVqeAec != nil || self.speexAec != nil)

            if usingSoftAec {
                // Stage 2 (Primary): outEngine.mainMixerNode feeds Entity's own TTS reference (AUX speaker).
                mixerTapInstalled = true
                outEngine.mainMixerNode.installTap(onBus: 0, bufferSize: 1024, format: mixFmt) { [weak self] buf, when in
                    guard let self, let ch = buf.floatChannelData else { return }
                    let n = Int(buf.frameLength)
                    if let onTts = self.onTtsLevel, self.busy, n > 0 {
                        let ptr = ch[0]
                        var sum: Float = 0
                        for i in 0..<n { let s = ptr[i]; sum += s * s }
                        let rms = sqrtf(sum / Float(n))
                        // Map speech RMS (~0.02..0.28) cleanly into 0..1 dynamic vocal envelope.
                        onTts(min(1.0, rms * 4.8))
                    }
                    if let a = self.aec3 {
                        let clean = a.recordPlaybackHostTime(ch[0], count: n, sampleRate: mixFmt.sampleRate, hostTime: when.hostTime)
                        if !clean.isEmpty { self.emitBlocks(clean) }
                    } else if let vqe = self.localVqeAec {
                        vqe.recordPlaybackHostTime(ch[0], count: n, sampleRate: mixFmt.sampleRate, hostTime: when.hostTime)
                    } else if let s = self.speexAec {
                        let clean = s.recordPlaybackHostTime(ch[0], count: n, sampleRate: mixFmt.sampleRate, hostTime: when.hostTime)
                        if !clean.isEmpty { self.emitBlocks(clean) }
                    }
                }

                // Mic capture indexed by shared mach_absolute_time hostTime.
                input.installTap(onBus: 0, bufferSize: 1024, format: inFmt) { [weak self] buf, when in
                    guard let self, let ch = buf.floatChannelData else { return }
                    let n = Int(buf.frameLength)
                    if let a = self.aec3 {
                        let clean = a.processCaptureHostTime(ch[0], count: n, sampleRate: inFmt.sampleRate, hostTime: when.hostTime)
                        if !clean.isEmpty { self.emitBlocks(clean) }
                    } else if let vqe = self.localVqeAec {
                        vqe.processCaptureHostTime(ch[0], count: n, sampleRate: inFmt.sampleRate, hostTime: when.hostTime)
                    } else if let s = self.speexAec {
                        let clean = s.processCaptureHostTime(ch[0], count: n, sampleRate: inFmt.sampleRate, hostTime: when.hostTime)
                        if !clean.isEmpty { self.emitBlocks(clean) }
                    }
                }
            } else {
                let mono = AVAudioFormat(standardFormatWithSampleRate: inFmt.sampleRate, channels: 1)!
                guard let conv = AVAudioConverter(from: mono, to: fmt16) else { throw FaceError("no converter from \(inFmt)") }
                input.installTap(onBus: 0, bufferSize: 1024, format: inFmt) { [weak self] buf, _ in
                    guard let self, let ch = buf.floatChannelData else { return }
                    let m = AVAudioPCMBuffer(pcmFormat: mono, frameCapacity: buf.frameLength)!
                    m.frameLength = buf.frameLength
                    m.floatChannelData![0].update(from: ch[0], count: Int(buf.frameLength))
                    let cap = AVAudioFrameCount(Double(buf.frameLength) * Double(SR) / inFmt.sampleRate) + 32
                    let out = AVAudioPCMBuffer(pcmFormat: self.fmt16, frameCapacity: cap)!
                    var fed = false
                    conv.convert(to: out, error: nil) { _, status in
                        if fed { status.pointee = .noDataNow; return nil }
                        fed = true; status.pointee = .haveData; return m
                    }
                    let arr = Array(UnsafeBufferPointer(start: out.floatChannelData![0], count: Int(out.frameLength)))
                    self.emitBlocks(arr)
                }
            }
        }

        // Start playback engine first so CoreAudio registers this PID before creating self-excluding Process Tap!
        outEngine.prepare()
        try outEngine.start()
        player.play()
        // Cache hardware output latency ONCE at startup (strictly outside lock, never polled in ticker).
        let outLatSec = max(0.0, outEngine.outputNode.presentationLatency + outEngine.outputNode.latency)
        self.cachedLatencySamples = Int(outLatSec * Double(TTS_SR))
        if let inEng = self.inEngine {
            inEng.prepare()
            try inEng.start()
        }

        // Stage 1 (External system audio): self-excluding macOS CoreAudio Process Tap cancels
        // YouTube/Chrome/Spotify on MacBook Pro Speakers independently from Entity's AUX speaker!
        #if os(macOS)
        let usingSoftAec = (self.aec3 != nil || self.localVqeAec != nil || self.speexAec != nil)
        if mic && usingSoftAec && sysAec {
            if #available(macOS 14.2, *) {
                let tap = SystemAudioTap()
                tap.onRouteChange = { [weak self] in
                    self?.onConfigChange?()
                }
                do {
                    try tap.start(excludeSelf: true) { [weak self] ptr, count, sr, hostTime in
                        guard let self else { return }
                        if let a = self.aec3 {
                            let clean = a.recordSystemPlaybackHostTime(ptr, count: count, sampleRate: sr, hostTime: hostTime)
                            if !clean.isEmpty { self.emitBlocks(clean) }
                        } else if let vqe = self.localVqeAec {
                            vqe.recordSystemPlaybackHostTime(ptr, count: count, sampleRate: sr, hostTime: hostTime)
                        } else if let s = self.speexAec {
                            let clean = s.recordSystemPlaybackHostTime(ptr, count: count, sampleRate: sr, hostTime: hostTime)
                            if !clean.isEmpty { self.emitBlocks(clean) }
                        }
                    }
                    self.sysTap = tap
                    self.sysAecActive = true
                } catch {
                    log("system audio tap unavailable (\(error)); using TTS-only AEC reference")
                }
            }
        }
        #endif

        let obs1 = NotificationCenter.default.addObserver(
            forName: .AVAudioEngineConfigurationChange,
            object: outEngine,
            queue: nil
        ) { [weak self] _ in
            self?.onConfigChange?()
        }
        configObservers.append(obs1)
        if let inEng = self.inEngine {
            let obs2 = NotificationCenter.default.addObserver(
                forName: .AVAudioEngineConfigurationChange,
                object: inEng,
                queue: nil
            ) { [weak self] _ in
                self?.onConfigChange?()
            }
            configObservers.append(obs2)
        }
    }

    private func emitBlocks(_ samples: [Float]) {
        emitLock.lock()
        acc += samples
        var ready: [[Float]] = []
        while acc.count >= BLOCK {
            ready.append(Array(acc[0..<BLOCK]))
            acc.removeFirst(BLOCK)
        }
        emitLock.unlock()
        for block in ready {
            if let onLevel = self.onLevel {
                var sum: Float = 0
                for x in block { sum += x * x }
                let rms = sqrtf(sum / Float(BLOCK))
                onLevel(min(1, rms * 6))
            }
            cont?.yield(block)
        }
    }

    public func stop() {
        for obs in configObservers {
            NotificationCenter.default.removeObserver(obs)
        }
        configObservers.removeAll()
        #if os(macOS)
        if #available(macOS 14.2, *), let tap = sysTap as? SystemAudioTap {
            tap.stop()
        }
        sysTap = nil
        #endif
        clear()
        localVqeAec?.finish()
        if mixerTapInstalled {
            outEngine.mainMixerNode.removeTap(onBus: 0)
            mixerTapInstalled = false
        }
        if hasMic {
            (inEngine ?? outEngine).inputNode.removeTap(onBus: 0)
        }
        inEngine?.stop()
        outEngine.stop()
        cont?.finish()
    }

    public func put(_ audio: [Float]) {
        let b = AVAudioPCMBuffer(pcmFormat: fmt24, frameCapacity: AVAudioFrameCount(audio.count))!
        b.frameLength = AVAudioFrameCount(audio.count)
        let dst = b.floatChannelData![0]
        // 140 Hz 1-pole high-pass removes cheap-speaker boom + clean 1.45x soft-knee limiter above 0.85
        let alpha: Float = 0.964
        var xPrev = hpPrevIn
        var yPrev = hpPrevOut
        for i in 0..<audio.count {
            let x = audio[i]
            let y = alpha * (yPrev + x - xPrev)
            xPrev = x
            yPrev = y
            var v = y * 1.45
            let av = abs(v)
            if av > 0.85 {
                let excess = av - 0.85
                v = (v >= 0 ? 1 : -1) * (0.85 + 0.13 * tanhf(excess / 0.13))
            }
            dst[i] = v
        }
        hpPrevIn = xPrev
        hpPrevOut = yPrev
        let snapBefore = currentPlayerSample()
        lock.lock()
        let wasIdle = (queued == 0)
        queued += 1
        bufLens.append(audio.count)
        if wasIdle {
            utteranceStartPlayed = playedN
            lastReportedPlayed = playedN
            anchorPlayerSample = snapBefore
        }
        let g = gen
        lock.unlock()
        player.scheduleBuffer(b, completionCallbackType: .dataPlayedBack) { [weak self] _ in
            guard let self else { return }
            // NEVER call player.lastRenderTime / playerTime inside AVAudioPlayerNode's
            // completion handler: player.stop() synchronously drains this queue while
            // holding AVAudioPlayerNode's mutex -> guaranteed AB/BA deadlock on barge-in.
            self.lock.lock()
            if g == self.gen {
                self.queued = max(0, self.queued - 1)
                self.playedN += audio.count
                if !self.bufLens.isEmpty { self.bufLens.removeFirst() }
                self.anchorPlayerSample = nil
                if self.queued == 0 {
                    self.lastReportedPlayed = max(self.lastReportedPlayed, self.playedN)
                }
            }
            self.lock.unlock()
        }
    }

    public func clear() {
        let frozen = self.played
        lock.lock()
        gen += 1
        queued = 0
        bufLens.removeAll()
        anchorPlayerSample = nil
        playedN = max(playedN, frozen)
        lastReportedPlayed = playedN
        utteranceStartPlayed = playedN
        lock.unlock()
        player.stop()
        if outEngine.isRunning {
            player.play()
        }
    }

    /// Play an inaudible low-amplitude keep-alive buffer when idle so cheap AUX/BT speakers don't auto-sleep.
    public func putSilent(_ audio: [Float]) {
        guard !busy, outEngine.isRunning else { return }
        let b = AVAudioPCMBuffer(pcmFormat: fmt24, frameCapacity: AVAudioFrameCount(audio.count))!
        b.frameLength = AVAudioFrameCount(audio.count)
        audio.withUnsafeBufferPointer { b.floatChannelData![0].update(from: $0.baseAddress!, count: audio.count) }
        player.scheduleBuffer(b)
    }

    /// Play a subtle, warm non-verbal feedback chime ("think" or "wake") without colliding with speech.
    public func playChime(_ kind: String) {
        guard !busy, outEngine.isRunning else { return }
        if !player.isPlaying { player.play() }
        let sr = Float(TTS_SR)
        let dur: Float = kind == "wake" ? 0.16 : 0.22
        let n = Int(sr * dur)
        let f1: Float = kind == "wake" ? 587.33 : 440.0
        let f2: Float = kind == "wake" ? 880.0  : 554.37
        let gain: Float = kind == "wake" ? 0.28 : 0.24
        var pcm = [Float](repeating: 0, count: n)
        let half = n / 2
        for i in 0..<n {
            let t = Float(i) / sr
            let freq = i < half ? f1 : f2
            let localT = Float(i < half ? i : (i - half)) / Float(max(1, half))
            let env = sinf(.pi * localT) * expf(-localT * 1.1)
            pcm[i] = gain * env * sinf(2 * .pi * freq * t)
        }
        let b = AVAudioPCMBuffer(pcmFormat: fmt24, frameCapacity: AVAudioFrameCount(n))!
        b.frameLength = AVAudioFrameCount(n)
        pcm.withUnsafeBufferPointer { b.floatChannelData![0].update(from: $0.baseAddress!, count: n) }
        player.scheduleBuffer(b)
    }

    private func currentPlayerSample() -> AVAudioFramePosition? {
        guard let nodeTime = player.lastRenderTime,
              let pt = player.playerTime(forNodeTime: nodeTime),
              pt.sampleTime >= 0 else { return nil }
        return pt.sampleTime
    }

    private func outputLatencySamples() -> Int {
        return cachedLatencySamples
    }

    public var busy: Bool { lock.lock(); defer { lock.unlock() }; return queued > 0 }
    public var played: Int {
        let nowSample = currentPlayerSample()
        let lat = outputLatencySamples()
        lock.lock(); defer { lock.unlock() }
        guard queued > 0 else {
            lastReportedPlayed = max(lastReportedPlayed, playedN)
            return playedN
        }
        var inBuf = 0
        if let headLen = bufLens.first, let nowS = nowSample {
            if anchorPlayerSample == nil {
                anchorPlayerSample = nowS
            }
            if let anc = anchorPlayerSample {
                inBuf = max(0, min(headLen, Int(nowS - anc)))
            }
        }
        let rendered = playedN + inBuf
        let speaker = max(utteranceStartPlayed, rendered - lat)
        if speaker > lastReportedPlayed {
            lastReportedPlayed = speaker
        }
        return lastReportedPlayed
    }
}
