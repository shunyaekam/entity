// Speakers and mic through one AVAudioEngine. With the mic on, Apple's voice-processing I/O is
// enabled: echo cancellation against what this engine plays, so barge-in works on speakers.
// Supports both macOS and iOS (configures AVAudioSession on iOS).
import AVFoundation
import Foundation

public final class AudioIO: Sink {
    private let engine = AVAudioEngine()
    private let player = AVAudioPlayerNode()
    private let fmt24 = AVAudioFormat(standardFormatWithSampleRate: Double(TTS_SR), channels: 1)!
    private let fmt16 = AVAudioFormat(standardFormatWithSampleRate: Double(SR), channels: 1)!
    private let lock = NSLock()
    private var gen = 0, queued = 0, playedN = 0
    private var acc: [Float] = []
    private var cont: AsyncStream<[Float]>.Continuation?
    private let hasMic: Bool
    /// Optional RMS level callback (0...1) per mic block for waveform meters.
    public var onLevel: ((Float) -> Void)?
    /// 32 ms blocks of 16 kHz mono mic audio (echo-cancelled). Empty stream without the mic.
    public private(set) var blocks: AsyncStream<[Float]>!

    public init(mic: Bool) throws {
        self.hasMic = mic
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
        if mic {
            let input = engine.inputNode
            try input.setVoiceProcessingEnabled(true)
            // don't duck other apps' audio while listening
            input.voiceProcessingOtherAudioDuckingConfiguration = .init(enableAdvancedDucking: false, duckingLevel: .min)
        }
        engine.attach(player)
        engine.connect(player, to: engine.mainMixerNode, format: fmt24)
        if mic {
            let input = engine.inputNode
            let inFmt = input.outputFormat(forBus: 0)  // may be several channels; channel 0 is the processed mic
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
                let ptr = UnsafeBufferPointer(start: out.floatChannelData![0], count: Int(out.frameLength))
                self.acc += ptr
                while self.acc.count >= BLOCK {
                    let block = Array(self.acc[0..<BLOCK])
                    self.acc.removeFirst(BLOCK)
                    if let onLevel = self.onLevel {
                        var sum: Float = 0
                        for x in block { sum += x * x }
                        let rms = sqrtf(sum / Float(BLOCK))
                        onLevel(min(1, rms * 6))
                    }
                    self.cont?.yield(block)
                }
            }
        }
        engine.prepare()
        try engine.start()
        player.play()
    }

    public func stop() {
        clear()
        if hasMic {
            engine.inputNode.removeTap(onBus: 0)
        }
        engine.stop()
        cont?.finish()
    }

    public func put(_ audio: [Float]) {
        let b = AVAudioPCMBuffer(pcmFormat: fmt24, frameCapacity: AVAudioFrameCount(audio.count))!
        b.frameLength = AVAudioFrameCount(audio.count)
        audio.withUnsafeBufferPointer { b.floatChannelData![0].update(from: $0.baseAddress!, count: audio.count) }
        lock.lock(); queued += 1; let g = gen; lock.unlock()
        player.scheduleBuffer(b, completionCallbackType: .dataPlayedBack) { [weak self] _ in
            guard let self else { return }
            self.lock.lock()
            if g == self.gen { self.queued -= 1; self.playedN += audio.count }
            self.lock.unlock()
        }
    }

    public func clear() {
        lock.lock(); gen += 1; queued = 0; lock.unlock()
        player.stop()  // drops every scheduled buffer now
        if engine.isRunning {
            player.play()
        }
    }

    public var busy: Bool { lock.lock(); defer { lock.unlock() }; return queued > 0 }
    public var played: Int { lock.lock(); defer { lock.unlock() }; return playedN }
}
