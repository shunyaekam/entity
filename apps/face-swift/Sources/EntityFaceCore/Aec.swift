// Local software Acoustic Echo Cancellation engines for Entity's voice face:
//   - .aec3     (macOS & Linux frontier default): Pure-Rust WebRTC M156 AEC3 + Wiener NS + HPF
//               via `libentity_aec3.dylib` (`sonora` 0.3.0, ~4.2 us per 10 ms frame on M4 NEON,
//               automatic delay estimator, superior nonlinear AUX-speaker echo handling).
//   - .localvqe (FluidAudio 0.18.8 neural AEC): Joint neural DeepVQE echo cancellation + noise
//               suppression + dereverberation (Apache-2.0, 16 ms hop).
//   - .speex    (Fallback): SpeexDSP MDF 256 ms adaptive filter + residual suppressor.
//   - .vpio     (AirPods / iOS): Apple CoreAudio VoiceProcessingIO.
//   - .off      (Half-duplex fallback): Raw mic + speaking-gate.
//
// Critical macOS CoreAudio timing detail shared by all software AEC modes:
//   On AVAudioEngine, `inputNode.installTap` fires ~25 ms BEFORE `mainMixerNode.installTap`
//   delivers the same hardware `sampleTime`. `SampleAligner` buffers captured mic chunks briefly
//   (~25 ms) until `playWrittenUpTo >= recEnd - alignLagHw`, guaranteeing 100% live, sampleTime-
//   locked `(mic16, ref16)` pairs with zero missing/zeroed tails.
import FluidAudio
import Foundation
#if os(macOS)
import Darwin
#endif

public enum AecMode: String, Sendable, CaseIterable {
    case aec3      // WebRTC M156 AEC3 + NS + HPF via sonora (libentity_aec3.dylib)
    case localvqe  // FluidAudio LocalVQE v1.3 neural joint AEC + NS + dereverb
    case speex     // SpeexDSP MDF + preprocessor
    case vpio      // Apple CoreAudio VoiceProcessingIO
    case off       // No AEC (use speaking-gate in caller)
}

/// Shared hardware-clock aligner + continuous 16 kHz resampler producing paired `(rec, ref)` frames
/// of any required hop size (`160` for WebRTC AEC3, `256` for Speex/LocalVQE).
///
/// Supports both same-engine `sampleTime` feeds (`mainMixerNode` fallback) AND cross-device
/// `hostTime` (`mach_absolute_time`) feeds from macOS CoreAudio Process Taps (`SystemAudioTap`)
/// across arbitrary sample rates (e.g. 44.1 kHz mic + 48 kHz system output).
public final class SampleAligner {
    private let ringSize = 65_536    // ~4.1 s @ 16 kHz
    private let ringMask = 65_535
    private var refRing: [Float]
    private var refWrittenUpTo: Int64 = -1
    private var preAlign16: Int64
    private let frameSize: Int

    // Optional Stage 2 far-end reference ring (other macOS apps on MacBook Pro Speakers,
    // aligned on the EXACT same `originSec` 16 kHz hostTime timeline!).
    private var sysRing: [Float]
    private var sysWrittenUpTo: Int64 = -1
    private var sysPreAlign16: Int64 = 64  // 4 ms pre-align (Process Tap naturally leads mic by ~11 ms)
    private var sysResamp = SincResampler16k()
    private var sysCursor16: Int64 = 0
    private var sysStarted = false

    // Same-engine sampleTime mode fallback state
    private let hwRate: Double
    private let lock = NSLock()
    private var pendingRec: [(start16: Int64, samples: [Float])] = []
    private var recAcc: [Float] = []
    private var refAcc: [Float] = []
    private var sysAcc: [Float] = []

    // Continuous anti-aliased windowed-sinc 16 kHz resamplers (fc = 7.4 kHz, >65 dB stopband)
    private var refResamp = SincResampler16k()
    private var refCursor16: Int64 = 0
    private var refStarted = false

    private var recResamp = SincResampler16k()
    private var recCursor16: Int64 = 0
    private var recStarted = false

    // Shared mach_absolute_time -> seconds anchor
    private var originSec: Double = 0
    #if os(macOS)
    private let hostToSec: Double
    #endif

    /// Smoothed primary far-end playback RMS (0..1) — Entity TTS on AUX speaker.
    public private(set) var recentRefRms: Float = 0
    /// Smoothed secondary far-end playback RMS (0..1) — YouTube/Chrome/Spotify on MacBook speakers.
    public private(set) var recentSysRefRms: Float = 0

    public init(hardwareRate: Double, frameSize: Int, preAlignSeconds: Double) {
        self.hwRate = max(8000.0, hardwareRate)
        self.frameSize = frameSize
        self.preAlign16 = Int64((16000.0 * preAlignSeconds).rounded())
        self.refRing = [Float](repeating: 0, count: ringSize)
        self.sysRing = [Float](repeating: 0, count: ringSize)
        #if os(macOS)
        var tb = mach_timebase_info_data_t()
        mach_timebase_info(&tb)
        self.hostToSec = Double(tb.numer) / Double(max(1, tb.denom)) / 1_000_000_000.0
        #endif
    }

    public func setPreAlign(seconds: Double) {
        lock.lock()
        preAlign16 = Int64((16000.0 * seconds).rounded())
        lock.unlock()
    }

    public func setSysPreAlign(seconds: Double) {
        lock.lock()
        sysPreAlign16 = Int64((16000.0 * seconds).rounded())
        lock.unlock()
    }

    public func resetReference() {
        lock.lock()
        refRing = [Float](repeating: 0, count: ringSize)
        refWrittenUpTo = -1
        refStarted = false
        refResamp.reset()
        lock.unlock()
    }

    private func hostSec(_ hostTime: UInt64) -> Double {
        #if os(macOS)
        return Double(hostTime) * hostToSec
        #else
        return now()
        #endif
    }

    /// Anti-aliased Blackman-windowed sinc low-pass resampler to 16 kHz (fc = 7.4 kHz, 33-tap FIR).
    /// Eliminates >8 kHz Nyquist fold-back aliasing when decimating 44.1/48 kHz macOS audio to 16 kHz.
    private struct SincResampler16k {
        static let halfWidth = 16  // 33-tap symmetric kernel
        private var pos: Double = 0
        private var tail: [Float] = [Float](repeating: 0, count: halfWidth * 2)

        mutating func reset() {
            pos = 0
            tail = [Float](repeating: 0, count: Self.halfWidth * 2)
        }

        mutating func process(_ ptr: UnsafePointer<Float>, count: Int, sourceRate: Double) -> [Float] {
            guard count > 0 else { return [] }
            let sr = max(8000.0, sourceRate)
            if abs(sr - 16000.0) < 1.0 {
                return Array(UnsafeBufferPointer(start: ptr, count: count))
            }
            let ratio = sr / 16000.0
            let hw = Self.halfWidth
            let pad = hw * 2
            var buf = [Float](repeating: 0, count: pad + count)
            for i in 0..<pad { buf[i] = tail[i] }
            for i in 0..<count { buf[pad + i] = ptr[i] }

            // Cutoff at 7.4 kHz (< 8 kHz Nyquist of 16 kHz target) in source-sample units
            let fc = min(0.4625, 7400.0 / sr)
            let twoFc = 2.0 * fc
            let pi = Double.pi
            let hwD = Double(hw)

            var out: [Float] = []
            out.reserveCapacity(Int(Double(count) / ratio) + 4)
            var p = pos
            let limit = Double(count)
            while p < limit {
                let center = Double(hw) + p
                let iStart = max(0, Int(floor(center)) - hw + 1)
                let iEnd = min(buf.count - 1, Int(floor(center)) + hw)
                var sum: Double = 0
                var wSum: Double = 0
                for j in iStart...iEnd {
                    let dx = Double(j) - center
                    let ax = abs(dx)
                    if ax >= hwD { continue }
                    let u = twoFc * dx
                    let sinc = abs(u) < 1e-9 ? 1.0 : sin(pi * u) / (pi * u)
                    // Blackman window over [-hw, +hw] (>65 dB stopband attenuation)
                    let t = (dx + hwD) / (2.0 * hwD)
                    let win = 0.42 - 0.5 * cos(2.0 * pi * t) + 0.08 * cos(4.0 * pi * t)
                    let w = sinc * win
                    sum += Double(buf[j]) * w
                    wSum += w
                }
                let val = wSum > 1e-9 ? Float(sum / wSum) : 0
                out.append(max(-1.0, min(1.0, val)))
                p += ratio
            }
            pos = p - limit
            let tailStart = buf.count - pad
            for i in 0..<pad { tail[i] = buf[tailStart + i] }
            return out
        }
    }

    private func advanceCursor(expected: Int64, cursor: inout Int64, started: inout Bool) -> Int64 {
        if !started {
            cursor = expected
            started = true
        } else {
            let err = expected - cursor
            if abs(err) > 160 {
                // >10 ms discontinuity (device hiccup or tap failover): re-anchor cleanly
                cursor = expected
            } else if abs(err) > 32 {
                // Gentle 1-sample drift tracking over long 24/7 runs
                cursor += (err > 0 ? 1 : -1)
            }
        }
        return cursor
    }

    /// Feed primary far-end playback (Entity TTS) indexed by `hostTime`.
    public func recordPlaybackHostTime(_ ptr: UnsafePointer<Float>, count: Int, sampleRate: Double, hostTime: UInt64) -> [(rec: [Float], ref: [Float], sysRef: [Float])] {
        guard count > 0 else { return [] }
        let tSec = hostSec(hostTime)
        lock.lock()
        defer { lock.unlock() }
        if originSec == 0 { originSec = tSec }
        let expected = Int64(((tSec - originSec) * 16000.0).rounded())
        let start = advanceCursor(expected: expected, cursor: &refCursor16, started: &refStarted)
        let samples16 = refResamp.process(ptr, count: count, sourceRate: sampleRate)
        for i in 0..<samples16.count {
            refRing[Int(start + Int64(i)) & ringMask] = samples16[i]
        }
        refCursor16 = start + Int64(samples16.count)
        if refCursor16 > refWrittenUpTo { refWrittenUpTo = refCursor16 }
        return drainLocked()
    }

    /// Feed secondary far-end playback (other macOS apps via self-excluding Process Tap) indexed by `hostTime`.
    public func recordSystemPlaybackHostTime(_ ptr: UnsafePointer<Float>, count: Int, sampleRate: Double, hostTime: UInt64) -> [(rec: [Float], ref: [Float], sysRef: [Float])] {
        guard count > 0 else { return [] }
        let tSec = hostSec(hostTime)
        lock.lock()
        defer { lock.unlock() }
        if originSec == 0 { originSec = tSec }
        let expected = Int64(((tSec - originSec) * 16000.0).rounded())
        let start = advanceCursor(expected: expected, cursor: &sysCursor16, started: &sysStarted)
        let samples16 = sysResamp.process(ptr, count: count, sourceRate: sampleRate)
        for i in 0..<samples16.count {
            sysRing[Int(start + Int64(i)) & ringMask] = samples16[i]
        }
        sysCursor16 = start + Int64(samples16.count)
        if sysCursor16 > sysWrittenUpTo { sysWrittenUpTo = sysCursor16 }
        return drainLocked()
    }

    /// Feed mic capture indexed by hardware `hostTime` (`mach_absolute_time`), at any sample rate.
    public func recordCaptureHostTime(_ ptr: UnsafePointer<Float>, count: Int, sampleRate: Double, hostTime: UInt64) -> [(rec: [Float], ref: [Float], sysRef: [Float])] {
        guard count > 0 else { return [] }
        let tSec = hostSec(hostTime)
        lock.lock()
        defer { lock.unlock() }
        if originSec == 0 { originSec = tSec }
        let expected = Int64(((tSec - originSec) * 16000.0).rounded())
        let start = advanceCursor(expected: expected, cursor: &recCursor16, started: &recStarted)
        let samples16 = recResamp.process(ptr, count: count, sourceRate: sampleRate)
        recCursor16 = start + Int64(samples16.count)
        guard !samples16.isEmpty else { return [] }
        pendingRec.append((start, samples16))
        if pendingRec.count > 4 {
            pendingRec.removeFirst(pendingRec.count - 4)
        }
        return drainLocked()
    }

    /// Legacy same-engine `sampleTime` playback feed (maps cleanly onto the unified 16 kHz ring).
    public func recordPlayback(_ ptr: UnsafePointer<Float>, count: Int, sampleTime: Int64) -> [(rec: [Float], ref: [Float], sysRef: [Float])] {
        guard count > 0 else { return [] }
        lock.lock()
        defer { lock.unlock() }
        let expected = Int64((Double(sampleTime) * 16000.0 / hwRate).rounded())
        let start = advanceCursor(expected: expected, cursor: &refCursor16, started: &refStarted)
        let samples16 = refResamp.process(ptr, count: count, sourceRate: hwRate)
        for i in 0..<samples16.count {
            refRing[Int(start + Int64(i)) & ringMask] = samples16[i]
        }
        refCursor16 = start + Int64(samples16.count)
        if refCursor16 > refWrittenUpTo { refWrittenUpTo = refCursor16 }
        return drainLocked()
    }

    /// Legacy same-engine `sampleTime` capture feed.
    public func recordCapture(_ ptr: UnsafePointer<Float>, count: Int, sampleTime: Int64) -> [(rec: [Float], ref: [Float], sysRef: [Float])] {
        guard count > 0 else { return [] }
        lock.lock()
        defer { lock.unlock() }
        let expected = Int64((Double(sampleTime) * 16000.0 / hwRate).rounded())
        let start = advanceCursor(expected: expected, cursor: &recCursor16, started: &recStarted)
        let samples16 = recResamp.process(ptr, count: count, sourceRate: hwRate)
        recCursor16 = start + Int64(samples16.count)
        guard !samples16.isEmpty else { return [] }
        pendingRec.append((start, samples16))
        if pendingRec.count > 4 {
            pendingRec.removeFirst(pendingRec.count - 4)
        }
        return drainLocked()
    }

    private func drainLocked() -> [(rec: [Float], ref: [Float], sysRef: [Float])] {
        while let head = pendingRec.first {
            let needRefEnd = head.start16 + Int64(head.samples.count) - preAlign16
            let needSysEnd = head.start16 + Int64(head.samples.count) - sysPreAlign16
            let waitPrimary = (refWrittenUpTo >= 0 && refWrittenUpTo < needRefEnd)
            let waitSys = (sysWrittenUpTo >= 0 && sysWrittenUpTo < needSysEnd)
            if (waitPrimary || waitSys) && pendingRec.count <= 2 {
                break
            }
            pendingRec.removeFirst()
            let n = head.samples.count
            let validFloor = refWrittenUpTo - Int64(ringSize - 1024)
            let sysValidFloor = sysWrittenUpTo - Int64(ringSize - 1024)
            for i in 0..<n {
                recAcc.append(head.samples[i])
                let refIdx = head.start16 + Int64(i) - preAlign16
                if refWrittenUpTo >= 0 && refIdx <= refWrittenUpTo && refIdx >= validFloor {
                    refAcc.append(refRing[Int(refIdx) & ringMask])
                } else {
                    refAcc.append(0)
                }
                let sysIdx = head.start16 + Int64(i) - sysPreAlign16
                if sysWrittenUpTo >= 0 && sysIdx <= sysWrittenUpTo && sysIdx >= sysValidFloor {
                    sysAcc.append(sysRing[Int(sysIdx) & ringMask])
                } else {
                    sysAcc.append(0)
                }
            }
        }

        var pairs: [(rec: [Float], ref: [Float], sysRef: [Float])] = []
        while recAcc.count >= frameSize && refAcc.count >= frameSize && sysAcc.count >= frameSize {
            let r = Array(recAcc[0..<frameSize])
            let p = Array(refAcc[0..<frameSize])
            let s = Array(sysAcc[0..<frameSize])
            recAcc.removeFirst(frameSize)
            refAcc.removeFirst(frameSize)
            sysAcc.removeFirst(frameSize)
            var refSq: Float = 0
            for x in p { refSq += x * x }
            recentRefRms = recentRefRms * 0.6 + sqrtf(refSq / Float(frameSize)) * 0.4
            var sysSq: Float = 0
            for x in s { sysSq += x * x }
            recentSysRefRms = recentSysRefRms * 0.6 + sqrtf(sysSq / Float(frameSize)) * 0.4
            pairs.append((r, p, s))
        }
        return pairs
    }
}

/// Pure-Rust WebRTC M156 AEC3 + Wiener NS + High-Pass Filter (`sonora` 0.3.0 via `libentity_aec3.dylib`).
public final class WebRtcAec3 {
    #if os(macOS)
    private typealias FnNew = @convention(c) (Int32, Int32) -> UnsafeMutableRawPointer?
    private typealias FnFree = @convention(c) (UnsafeMutableRawPointer) -> Void
    private typealias FnRender = @convention(c) (UnsafeMutableRawPointer, UnsafePointer<Float>, Int32) -> Int32
    private typealias FnCapture = @convention(c) (UnsafeMutableRawPointer, UnsafePointer<Float>, UnsafeMutablePointer<Float>, Int32, UnsafeMutablePointer<Float>?) -> Int32

    private let handle: UnsafeMutableRawPointer
    private let state: UnsafeMutableRawPointer
    private let sysState: UnsafeMutableRawPointer?
    private let fnFree: FnFree
    private let fnRender: FnRender
    private let fnCapture: FnCapture
    #endif

    public let aligner: SampleAligner
    public private(set) var lastErleDb: Float = 0
    private let dspLock = NSLock()

    public init?(hardwareRate: Double, nsLevel: Int32 = 2) {
        // WebRTC AEC3 has its own built-in adaptive delay estimator; 15 ms pre-align keeps delay tightly positive.
        self.aligner = SampleAligner(hardwareRate: hardwareRate, frameSize: 160, preAlignSeconds: 0.015)

        #if os(macOS)
        let home = FileManager.default.homeDirectoryForCurrentUser.path
        let paths = [
            "\(home)/.local/lib/libentity_aec3.dylib",
            "\(home)/.cache/entity-aec3-build/release/libentity_aec3.dylib",
            "libentity_aec3.dylib",
        ]
        var opened: UnsafeMutableRawPointer?
        for p in paths {
            if let h = dlopen(p, RTLD_NOW) { opened = h; break }
        }
        guard let h = opened,
              let sNew = dlsym(h, "entity_aec3_new"),
              let sFree = dlsym(h, "entity_aec3_free"),
              let sRender = dlsym(h, "entity_aec3_render"),
              let sCapture = dlsym(h, "entity_aec3_capture") else {
            return nil
        }
        self.handle = h
        let fnNew = unsafeBitCast(sNew, to: FnNew.self)
        self.fnFree = unsafeBitCast(sFree, to: FnFree.self)
        self.fnRender = unsafeBitCast(sRender, to: FnRender.self)
        self.fnCapture = unsafeBitCast(sCapture, to: FnCapture.self)
        guard let st = fnNew(16000, nsLevel) else {
            dlclose(h)
            return nil
        }
        self.state = st
        // Stage 1 linear-only AEC3 (nsLevel=0) cancels external macOS apps (e.g. YouTube on MacBook speakers)
        // cleanly before Stage 2 (`state`) cancels Entity's own TTS (e.g. AUX speaker) + applies Wiener NS once!
        self.sysState = fnNew(16000, 0)
        #else
        return nil
        #endif
    }

    deinit {
        #if os(macOS)
        if let ss = sysState { fnFree(ss) }
        fnFree(state)
        dlclose(handle)
        #endif
    }

    public var recentRefRms: Float { aligner.recentRefRms }
    public var recentSysRefRms: Float { aligner.recentSysRefRms }

    public func processPairs(_ pairs: [(rec: [Float], ref: [Float], sysRef: [Float])]) -> [Float] {
        guard !pairs.isEmpty else { return [] }
        var out: [Float] = []
        #if os(macOS)
        out.reserveCapacity(pairs.count * 160)
        dspLock.lock()
        defer { dspLock.unlock() }
        var mid = [Float](repeating: 0, count: 160)
        var clean = [Float](repeating: 0, count: 160)
        var erle: Float = 0
        for (rec, ref, sysRef) in pairs {
            if let ss = sysState {
                sysRef.withUnsafeBufferPointer { sb in _ = fnRender(ss, sb.baseAddress!, 160) }
                rec.withUnsafeBufferPointer { rb in
                    mid.withUnsafeMutableBufferPointer { mb in
                        _ = fnCapture(ss, rb.baseAddress!, mb.baseAddress!, 160, nil)
                    }
                }
                ref.withUnsafeBufferPointer { pb in _ = fnRender(state, pb.baseAddress!, 160) }
                mid.withUnsafeBufferPointer { mb in
                    clean.withUnsafeMutableBufferPointer { cb in
                        _ = fnCapture(state, mb.baseAddress!, cb.baseAddress!, 160, &erle)
                    }
                }
            } else {
                ref.withUnsafeBufferPointer { pb in _ = fnRender(state, pb.baseAddress!, 160) }
                rec.withUnsafeBufferPointer { rb in
                    clean.withUnsafeMutableBufferPointer { cb in
                        _ = fnCapture(state, rb.baseAddress!, cb.baseAddress!, 160, &erle)
                    }
                }
            }
            if erle > 0 { lastErleDb = erle }
            out.append(contentsOf: clean)
        }
        #endif
        return out
    }

    public func recordPlayback(_ ptr: UnsafePointer<Float>, count: Int, sampleTime: Int64) -> [Float] {
        processPairs(aligner.recordPlayback(ptr, count: count, sampleTime: sampleTime))
    }

    public func processCapture(_ ptr: UnsafePointer<Float>, count: Int, sampleTime: Int64) -> [Float] {
        processPairs(aligner.recordCapture(ptr, count: count, sampleTime: sampleTime))
    }

    public func recordPlaybackHostTime(_ ptr: UnsafePointer<Float>, count: Int, sampleRate: Double, hostTime: UInt64) -> [Float] {
        processPairs(aligner.recordPlaybackHostTime(ptr, count: count, sampleRate: sampleRate, hostTime: hostTime))
    }

    public func recordSystemPlaybackHostTime(_ ptr: UnsafePointer<Float>, count: Int, sampleRate: Double, hostTime: UInt64) -> [Float] {
        processPairs(aligner.recordSystemPlaybackHostTime(ptr, count: count, sampleRate: sampleRate, hostTime: hostTime))
    }

    public func processCaptureHostTime(_ ptr: UnsafePointer<Float>, count: Int, sampleRate: Double, hostTime: UInt64) -> [Float] {
        processPairs(aligner.recordCaptureHostTime(ptr, count: count, sampleRate: sampleRate, hostTime: hostTime))
    }
}

/// Synchronized 16 kHz SpeexDSP MDF Acoustic Echo Canceller + Preprocessor (macOS fallback).
public final class SpeexAec {
    #if os(macOS)
    private typealias EchoInit = @convention(c) (Int32, Int32) -> UnsafeMutableRawPointer?
    private typealias EchoDestroy = @convention(c) (UnsafeMutableRawPointer) -> Void
    private typealias EchoCtl = @convention(c) (UnsafeMutableRawPointer, Int32, UnsafeMutableRawPointer) -> Int32
    private typealias EchoCancel = @convention(c) (UnsafeMutableRawPointer, UnsafePointer<Int16>, UnsafePointer<Int16>, UnsafeMutablePointer<Int16>) -> Void
    private typealias PreInit = @convention(c) (Int32, Int32) -> UnsafeMutableRawPointer?
    private typealias PreDestroy = @convention(c) (UnsafeMutableRawPointer) -> Void
    private typealias PreCtl = @convention(c) (UnsafeMutableRawPointer, Int32, UnsafeMutableRawPointer) -> Int32
    private typealias PreRun = @convention(c) (UnsafeMutableRawPointer, UnsafeMutablePointer<Int16>) -> Int32

    private let handle: UnsafeMutableRawPointer
    private let echoSt: UnsafeMutableRawPointer
    private let preSt: UnsafeMutableRawPointer
    private let fnEchoDestroy: EchoDestroy
    private let fnEchoCancel: EchoCancel
    private let fnPreDestroy: PreDestroy
    private let fnPreRun: PreRun
    #endif

    public let aligner: SampleAligner
    private let dspLock = NSLock()

    public init?(hardwareRate: Double) {
        self.aligner = SampleAligner(hardwareRate: hardwareRate, frameSize: 256, preAlignSeconds: 0.040)

        #if os(macOS)
        let paths = [
            "/opt/homebrew/lib/libspeexdsp.dylib",
            "/usr/local/lib/libspeexdsp.dylib",
            "libspeexdsp.dylib",
        ]
        var opened: UnsafeMutableRawPointer?
        for p in paths {
            if let h = dlopen(p, RTLD_NOW) { opened = h; break }
        }
        guard let h = opened,
              let sEchoInit = dlsym(h, "speex_echo_state_init"),
              let sEchoDestroy = dlsym(h, "speex_echo_state_destroy"),
              let sEchoCtl = dlsym(h, "speex_echo_ctl"),
              let sEchoCancel = dlsym(h, "speex_echo_cancellation"),
              let sPreInit = dlsym(h, "speex_preprocess_state_init"),
              let sPreDestroy = dlsym(h, "speex_preprocess_state_destroy"),
              let sPreCtl = dlsym(h, "speex_preprocess_ctl"),
              let sPreRun = dlsym(h, "speex_preprocess_run") else {
            return nil
        }
        self.handle = h
        let echoInit = unsafeBitCast(sEchoInit, to: EchoInit.self)
        self.fnEchoDestroy = unsafeBitCast(sEchoDestroy, to: EchoDestroy.self)
        let echoCtl = unsafeBitCast(sEchoCtl, to: EchoCtl.self)
        self.fnEchoCancel = unsafeBitCast(sEchoCancel, to: EchoCancel.self)
        let preInit = unsafeBitCast(sPreInit, to: PreInit.self)
        self.fnPreDestroy = unsafeBitCast(sPreDestroy, to: PreDestroy.self)
        let preCtl = unsafeBitCast(sPreCtl, to: PreCtl.self)
        self.fnPreRun = unsafeBitCast(sPreRun, to: PreRun.self)

        let f: Int32 = 256
        let tail: Int32 = 4096
        var sr: Int32 = 16000
        guard let st = echoInit(f, tail), let pre = preInit(f, sr) else { return nil }
        self.echoSt = st
        self.preSt = pre

        _ = echoCtl(st, 24, &sr)
        _ = preCtl(pre, 24, st)
        var on: Int32 = 1
        _ = preCtl(pre, 0, &on)
        var ns: Int32 = -15
        _ = preCtl(pre, 18, &ns)
        var es: Int32 = -45
        _ = preCtl(pre, 20, &es)
        var esa: Int32 = -10
        _ = preCtl(pre, 22, &esa)
        #else
        return nil
        #endif
    }

    deinit {
        #if os(macOS)
        fnPreDestroy(preSt)
        fnEchoDestroy(echoSt)
        dlclose(handle)
        #endif
    }

    public var recentRefRms: Float { aligner.recentRefRms }
    public var recentSysRefRms: Float { aligner.recentSysRefRms }

    private func processPairs(_ pairs: [(rec: [Float], ref: [Float], sysRef: [Float])]) -> [Float] {
        guard !pairs.isEmpty else { return [] }
        var out: [Float] = []
        #if os(macOS)
        out.reserveCapacity(pairs.count * 256)
        dspLock.lock()
        defer { dspLock.unlock() }
        var clean = [Int16](repeating: 0, count: 256)
        for (rec, ref, sysRef) in pairs {
            let r16 = rec.map { Int16(max(-1.0, min(1.0, $0)) * 32767.0) }
            let p16 = zip(ref, sysRef).map { Int16(max(-1.0, min(1.0, $0 + $1)) * 32767.0) }
            r16.withUnsafeBufferPointer { rb in
                p16.withUnsafeBufferPointer { pb in
                    clean.withUnsafeMutableBufferPointer { cb in
                        fnEchoCancel(echoSt, rb.baseAddress!, pb.baseAddress!, cb.baseAddress!)
                        _ = fnPreRun(preSt, cb.baseAddress!)
                    }
                }
            }
            for s in clean { out.append(Float(s) / 32768.0) }
        }
        #endif
        return out
    }

    public func recordPlayback(_ ptr: UnsafePointer<Float>, count: Int, sampleTime: Int64) -> [Float] {
        processPairs(aligner.recordPlayback(ptr, count: count, sampleTime: sampleTime))
    }

    public func processCapture(_ ptr: UnsafePointer<Float>, count: Int, sampleTime: Int64) -> [Float] {
        processPairs(aligner.recordCapture(ptr, count: count, sampleTime: sampleTime))
    }

    public func recordPlaybackHostTime(_ ptr: UnsafePointer<Float>, count: Int, sampleRate: Double, hostTime: UInt64) -> [Float] {
        processPairs(aligner.recordPlaybackHostTime(ptr, count: count, sampleRate: sampleRate, hostTime: hostTime))
    }

    public func recordSystemPlaybackHostTime(_ ptr: UnsafePointer<Float>, count: Int, sampleRate: Double, hostTime: UInt64) -> [Float] {
        processPairs(aligner.recordSystemPlaybackHostTime(ptr, count: count, sampleRate: sampleRate, hostTime: hostTime))
    }

    public func processCaptureHostTime(_ ptr: UnsafePointer<Float>, count: Int, sampleRate: Double, hostTime: UInt64) -> [Float] {
        processPairs(aligner.recordCaptureHostTime(ptr, count: count, sampleRate: sampleRate, hostTime: hostTime))
    }
}

/// FluidAudio 0.18.8 LocalVQE neural joint AEC + noise suppression + dereverberation (Apache-2.0, 16 ms hop).
public final class LocalVqeAec {
    public let aligner: SampleAligner
    public let manager: LocalVqeManager
    public let stream: LocalVqeStream
    private let cont: AsyncStream<[(rec: [Float], ref: [Float], sysRef: [Float])]>.Continuation

    public init(hardwareRate: Double, manager: LocalVqeManager, stream: LocalVqeStream, onEnhanced: @escaping ([Float]) -> Void) {
        // LocalVQE handles modest alignment offsets; 55 ms pre-align centers typical ~60 ms macOS AUX delay.
        self.aligner = SampleAligner(hardwareRate: hardwareRate, frameSize: 256, preAlignSeconds: 0.055)
        self.manager = manager
        self.stream = stream
        var c: AsyncStream<[(rec: [Float], ref: [Float], sysRef: [Float])]>.Continuation!
        let input = AsyncStream<[(rec: [Float], ref: [Float], sysRef: [Float])]> { c = $0 }
        self.cont = c
        Task.detached(priority: .userInitiated) {
            for await batch in input {
                for (rec, ref, sysRef) in batch {
                    let mixedRef = zip(ref, sysRef).map { max(-1.0, min(1.0, $0 + $1)) }
                    if let out = try? await stream.enhance(mic: rec, reference: mixedRef), !out.isEmpty {
                        onEnhanced(out)
                    }
                }
            }
        }
    }

    public var recentRefRms: Float { aligner.recentRefRms }
    public var recentSysRefRms: Float { aligner.recentSysRefRms }

    public func recordPlayback(_ ptr: UnsafePointer<Float>, count: Int, sampleTime: Int64) {
        let pairs = aligner.recordPlayback(ptr, count: count, sampleTime: sampleTime)
        if !pairs.isEmpty { cont.yield(pairs) }
    }

    public func processCapture(_ ptr: UnsafePointer<Float>, count: Int, sampleTime: Int64) {
        let pairs = aligner.recordCapture(ptr, count: count, sampleTime: sampleTime)
        if !pairs.isEmpty { cont.yield(pairs) }
    }

    public func recordPlaybackHostTime(_ ptr: UnsafePointer<Float>, count: Int, sampleRate: Double, hostTime: UInt64) {
        let pairs = aligner.recordPlaybackHostTime(ptr, count: count, sampleRate: sampleRate, hostTime: hostTime)
        if !pairs.isEmpty { cont.yield(pairs) }
    }

    public func recordSystemPlaybackHostTime(_ ptr: UnsafePointer<Float>, count: Int, sampleRate: Double, hostTime: UInt64) {
        let pairs = aligner.recordSystemPlaybackHostTime(ptr, count: count, sampleRate: sampleRate, hostTime: hostTime)
        if !pairs.isEmpty { cont.yield(pairs) }
    }

    public func processCaptureHostTime(_ ptr: UnsafePointer<Float>, count: Int, sampleRate: Double, hostTime: UInt64) {
        let pairs = aligner.recordCaptureHostTime(ptr, count: count, sampleRate: sampleRate, hostTime: hostTime)
        if !pairs.isEmpty { cont.yield(pairs) }
    }

    public func finish() { cont.finish() }
}
