// entity-face: the fast loop, native. mic → AEC → VAD → Smart Turn → Parakeet → you.said ;
// say → Kokoro → speakers ; barge-in or {"hush":true} stops speech at once.
//
//   entity-face                         mic in (echo-cancelled), events to stdout, say lines from stdin
//   entity-face --no-mic                mouth only
//   entity-face --test-wav a.wav --out-wav out.wav --metrics     files instead of mic and speakers
//   entity-face --fetch                 download every model into ~/.cache/entity-face, then exit
//   entity-face --transcribe a.wav      print what Parakeet hears in a file, then exit
import EntityFaceCore
import FluidAudio
import Foundation
#if os(macOS)
import Darwin
#endif

/// Fire-and-forget non-blocking UDP telemetry sender for live voice RMS -> `living-lamp` (:8793).
final class LampUdp: @unchecked Sendable {
    private let fd: Int32
    private var addr: sockaddr_in
    private let lock = NSLock()
    private var lastSent: Double = 0

    init?(host: String = "127.0.0.1", port: UInt16 = 8793) {
        #if os(macOS)
        let s = socket(AF_INET, SOCK_DGRAM, 0)
        guard s >= 0 else { return nil }
        _ = fcntl(s, F_SETFL, O_NONBLOCK)
        var sa = sockaddr_in()
        sa.sin_len = UInt8(MemoryLayout<sockaddr_in>.size)
        sa.sin_family = sa_family_t(AF_INET)
        sa.sin_port = port.bigEndian
        inet_pton(AF_INET, host, &sa.sin_addr)
        self.fd = s
        self.addr = sa
        #else
        return nil
        #endif
    }

    deinit {
        #if os(macOS)
        if fd >= 0 { close(fd) }
        #endif
    }

    func send(_ line: String, minInterval: Double = 0) {
        #if os(macOS)
        let t = now()
        lock.lock()
        if minInterval > 0 && t - lastSent < minInterval {
            lock.unlock()
            return
        }
        lastSent = t
        var sa = addr
        lock.unlock()
        let bytes = Array(line.utf8)
        bytes.withUnsafeBytes { raw in
            guard let base = raw.baseAddress else { return }
            withUnsafePointer(to: &sa) {
                $0.withMemoryRebound(to: sockaddr.self, capacity: 1) { ptr in
                    _ = sendto(fd, base, bytes.count, 0, ptr, socklen_t(MemoryLayout<sockaddr_in>.size))
                }
            }
        }
        #endif
    }
}

struct Opts {
    var gpuTail = true, noMic = false, fast = false, metrics = false, fetch = false, smartTurn = true, talker = true
    var aecMode: AecMode = .aec3
    var sysAec = true
    var outputDevice: String? = nil
    var speakerVerify = true
    var voiceprintPath: String = SpeakerVerifier.defaultPath.path
    var speakerThreshold: Float? = nil
    var enrollWavs: [String] = []
    var enrollDomain: String? = nil
    var replaceVoiceprint = false
    var replaceDomain = false
    var enrollMicSec = 0.0
    var verifyWavs: [String] = []
    var testWavs: [String] = [], transcribe: [String] = []
    var outWav: String?, sayFirst: String?
    var checkMs = 750, endMs = 1800, bargeBlocks = 3
    var smartThreshold: Float = 0.88, bargeOn: Float = 0.62, bargeMinRms: Float = 0.006, idleMinRms: Float = 0.003
    var ackAfter = 0.0, gap = 2.5, keepaliveS = 180.0
    var ack = "One sec.", sttModel = "v3", ttsEngine = "phonon", voice = ""
    var node = ProcessInfo.processInfo.environment["ENTITY_NODE"] ?? "mac"
}

let usage = """
    usage: entity-face [--no-mic] [--aec-mode aec3|localvqe|speex|vpio|off] [--no-aec] [--no-sys-aec]
                       [--output-device aux|speakers|default|NAME] [--node N]
                       [--voiceprint PATH] [--speaker-threshold 0.42] [--no-speaker-verify]
                       [--enroll-voice F]... [--enroll-domain D] [--replace-voiceprint] [--replace-domain]
                       [--enroll-mic SEC] [--verify-wav F]...
                       [--stt v3|phonon25|phonon2|bark3|bark3-clean] [--tts phonon|kokoro]
                       [--voice en_us_Easton] [--ack-after 0] [--ack "One sec."] [--no-talker]
                       [--no-smart-turn] [--turn-check-ms 750] [--smart-threshold 0.88] [--end-ms 1800]
                       [--barge-on 0.68] [--barge-blocks 4] [--barge-rms 0.008] [--keepalive-s 180]
                       [--test-wav F]... [--gap 2.5] [--out-wav F] [--say-first TEXT] [--fast]
                       [--metrics] [--fetch] [--transcribe F]...
    """

func parse() -> Opts {
    var o = Opts()
    var a = Array(CommandLine.arguments.dropFirst())
    func val() -> String {
        guard !a.isEmpty else { log("missing value\n\(usage)"); exit(2) }
        return a.removeFirst()
    }
    var endSet = false
    while !a.isEmpty {
        switch a.removeFirst() {
        case "--no-mic": o.noMic = true
        case "--no-aec": o.aecMode = .off
        case "--no-sys-aec": o.sysAec = false
        case "--output-device": o.outputDevice = val()
        case "--aec-mode": o.aecMode = AecMode(rawValue: val().lowercased()) ?? .aec3
        case "--voiceprint": o.voiceprintPath = (val() as NSString).expandingTildeInPath
        case "--speaker-threshold": o.speakerThreshold = Float(val())
        case "--no-speaker-verify": o.speakerVerify = false
        case "--enroll-voice": o.enrollWavs.append(val())
        case "--enroll-domain": o.enrollDomain = val()
        case "--replace-voiceprint": o.replaceVoiceprint = true
        case "--replace-domain": o.replaceDomain = true
        case "--enroll-mic": o.enrollMicSec = Double(val()) ?? 25.0
        case "--verify-wav": o.verifyWavs.append(val())
        case "--stt": o.sttModel = val().lowercased()
        case "--fast": o.fast = true
        case "--tts-cpu": o.gpuTail = false
        case "--gap": o.gap = Double(val()) ?? 2.5
        case "--metrics": o.metrics = true
        case "--fetch": o.fetch = true
        case "--no-smart-turn": o.smartTurn = false
        case "--no-talker": o.talker = false
        case "--test-wav": o.testWavs.append(val())
        case "--transcribe": o.transcribe.append(val())
        case "--out-wav": o.outWav = val()
        case "--say-first": o.sayFirst = val()
        case "--turn-check-ms": o.checkMs = Int(val()) ?? 750
        case "--smart-threshold": o.smartThreshold = Float(val()) ?? 0.88
        case "--end-ms": o.endMs = Int(val()) ?? 1800; endSet = true
        case "--barge-on": o.bargeOn = Float(val()) ?? 0.80
        case "--barge-blocks": o.bargeBlocks = Int(val()) ?? 5
        case "--barge-rms": o.bargeMinRms = Float(val()) ?? 0.015
        case "--idle-rms": o.idleMinRms = Float(val()) ?? 0.003
        case "--ack-after": o.ackAfter = Double(val()) ?? 0.0
        case "--ack": o.ack = val()
        case "--tts": o.ttsEngine = val().lowercased()
        case "--voice": o.voice = val()
        case "--keepalive-s": o.keepaliveS = Double(val()) ?? 180.0
        case "--node": o.node = val()
        case "-h", "--help": print(usage); exit(0)
        case let x: log("unknown flag \(x)\n\(usage)"); exit(2)
        }
    }
    if o.voice.isEmpty { o.voice = o.ttsEngine == "kokoro" ? "af_heart" : "en_us_Easton" }
    if !o.smartTurn && !endSet { o.endMs = 320 }  // v1's fixed silence
    return o
}

func loadTts(_ o: Opts) async throws -> SpeechSynthesizer {
    if o.ttsEngine == "kokoro" {
        return try await Tts.load(voice: o.voice, gpuTail: o.gpuTail)
    }
    return try await FastStreamingTts.load(voice: o.voice)
}

let o = parse()
AppLogger.minimumLevel = .warning
let test = !o.testWavs.isEmpty
let t0 = now()
let vpURL = URL(fileURLWithPath: o.voiceprintPath)

// ---------------------------------------------------------------- one-shot voiceprint modes

if !o.enrollWavs.isEmpty || o.enrollMicSec > 0 || !o.verifyWavs.isEmpty {
    let verifier = try await SpeakerVerifier.load(profileURL: vpURL, thresholdOverride: o.speakerThreshold)
    var didReplace = o.replaceVoiceprint
    var didReplaceDomain = o.replaceDomain
    for f in o.enrollWavs {
        let samples = try AudioConverter(sampleRate: Double(SR)).resampleAudioFile(URL(fileURLWithPath: f))
        let res = try await verifier.enroll(
            audio: samples,
            label: URL(fileURLWithPath: f).lastPathComponent,
            domain: o.enrollDomain,
            replace: didReplace,
            replaceDomain: didReplaceDomain
        )
        didReplace = false
        didReplaceDomain = false
        print(String(format: "enrolled %@ -> +%d clip(s), total=%d, centroids=%d, self_cos=%.3f, path=%@", f, res.clipsAdded, res.totalClips, res.centroidCount, res.avgSelfCosine, vpURL.path))
    }
    if o.enrollMicSec > 0 {
        let sec = max(2.0, min(60.0, o.enrollMicSec))
        let micDomain = o.enrollDomain ?? "room-mic"
        let capIO = try AudioIO(mic: true, aecMode: o.aecMode, sysAec: o.sysAec)
        log(String(format: "recording %.1f s from microphone (domain=%@, aec=%@) — speak naturally at your normal desk distance...", sec, micDomain, o.aecMode.rawValue))
        var captured: [Float] = []
        let targetSamples = Int(sec * Double(SR))
        var nextMarkSec = 5
        for await b in capIO.blocks {
            captured.append(contentsOf: b)
            let elapsedSec = captured.count / SR
            if elapsedSec >= nextMarkSec && captured.count < targetSamples {
                log(String(format: "recording... %d / %.0f s", elapsedSec, sec))
                nextMarkSec += 5
            }
            if captured.count >= targetSamples { break }
        }
        capIO.stop()
        let res = try await verifier.enroll(
            audio: captured,
            label: micDomain,
            domain: micDomain,
            replace: didReplace,
            replaceDomain: didReplaceDomain
        )
        print(String(format: "enrolled %@ (%.1fs) -> +%d clip(s), total=%d, centroids=%d, self_cos=%.3f, path=%@", micDomain, sec, res.clipsAdded, res.totalClips, res.centroidCount, res.avgSelfCosine, vpURL.path))
    }
    for f in o.verifyWavs {
        let samples = try AudioConverter(sampleRate: Double(SR)).resampleAudioFile(URL(fileURLWithPath: f))
        let r = try await verifier.verify(audio: samples)
        print(String(format: "[%@ %.1f ms] score=%.3f (centroid=%.3f best=%.3f thresh=%.2f) -> %@",
                     r.accepted ? "ACCEPT" : "REJECT", r.latencyMs, r.score, r.centroidScore, r.bestClipScore, r.effectiveThreshold, f))
    }
    exit(0)
}

// ---------------------------------------------------------------- one-shot fetch / transcribe

if o.fetch || !o.transcribe.isEmpty {
    _ = try await Models.hf(Models.vad)
    _ = try await Models.hf(Models.turn)
    let stt = try await Stt.load(variant: o.sttModel)
    if o.fetch {
        _ = try await loadTts(o)
        if o.speakerVerify {
            _ = try? await SpeakerVerifier.load(profileURL: vpURL, thresholdOverride: o.speakerThreshold)
        }
        if o.aecMode == .localvqe {
            _ = try await LocalVqeManager(config: LocalVqeConfig(variant: .v13, chunk: .realtime16ms, computeUnits: .cpuOnly))
        }
        log("models ready in \(Models.cache.path)")
    }
    for f in o.transcribe {
        let samples = try AudioConverter().resampleAudioFile(URL(fileURLWithPath: f))
        let ts = now()
        let txt = try await stt.transcribe(samples)
        let ms = (now() - ts) * 1000
        print(String(format: "[%@ %.0f ms] %@", o.sttModel, ms, txt))
    }
    exit(0)
}

// ---------------------------------------------------------------- load

async let sttL = Stt.load(variant: o.sttModel)
async let ttsL = loadTts(o)
async let verifierL: SpeakerVerifier? = {
    guard o.speakerVerify && !o.noMic else { return nil }
    return try? await SpeakerVerifier.load(profileURL: vpURL, thresholdOverride: o.speakerThreshold)
}()
let vad = try Vad(try await Models.hf(Models.vad))
let smart = o.smartTurn ? try SmartTurn(try await Models.hf(Models.turn)) : nil
let stt = try await sttL
let tts = try await ttsL
let verifier = await verifierL
let talker: Talker? = o.talker && o.ackAfter > 0 ? makeTalker() : nil

var localVqePair: (manager: LocalVqeManager, stream: LocalVqeStream)? = nil
if !o.noMic && o.outWav == nil && !test && o.aecMode == .localvqe {
    let mgr = try await LocalVqeManager(config: LocalVqeConfig(variant: .v13, chunk: .realtime16ms, computeUnits: .cpuOnly))
    let st = try await mgr.makeStream()
    localVqePair = (mgr, st)
}

let outURL = o.outWav.map { URL(fileURLWithPath: $0) } ?? (test ? FileManager.default.temporaryDirectory.appendingPathComponent("face-tts.wav") : nil)
let lampUdp: LampUdp? = (!test && outURL == nil) ? LampUdp(host: "127.0.0.1", port: 8793) : nil
let io: AudioIO? = outURL == nil ? try AudioIO(mic: !o.noMic, aecMode: o.aecMode, sysAec: o.sysAec, outputDevice: o.outputDevice, localVqe: localVqePair) : nil
io?.onTtsLevel = { level in
    guard let lampUdp else { return }
    lampUdp.send(String(format: "voice speaking %.3f\n", max(0.06, level)), minInterval: 0.025)
}
io?.onConfigChange = {
    log("audio route changed; exiting (75) so supervisor rebinds device")
    exit(75)
}
let sink: Sink = io ?? FileSink(outURL!)
let speaker = Speaker(tts, sink)
if o.ackAfter > 0 { await speaker.prepare([o.ack]) }
let out = Out()
let activeAec = io?.activeAecMode ?? .off
let sysTapTag = (io?.sysAecActive == true) ? "+sys" : ""
let outLabel = outURL?.path ?? (io?.activeOutputDevice ?? "speakers")
let spkTag: String = await {
    guard let verifier else { return "off" }
    if await verifier.isEnrolled {
        let clips = await verifier.clipCount
        let th = await verifier.currentThreshold
        return String(format: "camp++ (%d clips, cos>=%.2f)", clips, th)
    }
    return "camp++ (unenrolled pass-through)"
}()
log(String(format: "ready in %.1f s  (stt: %@, tts: %@/%@, turn: %@, talker: %@, out -> %@, echo cancel: %@%@, speaker: %@)", now() - t0,
           o.sttModel, o.ttsEngine, o.voice,
           o.smartTurn ? "smart turn v3.2 (p>=\(String(format: "%.2f", o.smartThreshold)), \(o.checkMs)ms)" : "\(o.endMs) ms silence",
           talker == nil ? "off" : "foundation models",
           outLabel, activeAec.rawValue, sysTapTag, spkTag))

// ---------------------------------------------------------------- shared state

final class State {
    let lock = NSLock()
    var lastSay = 0.0, heard = 0.0, acked = true, lastActivity = now()
    var talkerText: String?
    var sttPending = 0
    var lastUtteranceAudio: [Float] = []
    func with<T>(_ f: (State) -> T) -> T { lock.lock(); defer { lock.unlock() }; return f(self) }
}
let state = State()
var stats: [String: [Double]] = ["eos_to_text_ms": [], "stt_ms": [], "barge_in_ms": [], "hush_ms": [], "talker_ms": [], "verify_ms": []]
var said: [String] = []
let statsLock = NSLock()
func stat(_ k: String, _ v: Double) { statsLock.lock(); stats[k, default: []].append(v); statsLock.unlock() }

// ---------------------------------------------------------------- mouth: stdin → say / hush / voiceprint controls

Thread.detachNewThread {
    while let line = readLine(strippingNewline: true) {
        switch parseInbound(line) {
        case .say(let text)?:
            state.with { $0.lastSay = now(); $0.lastActivity = now() }
            speaker.say(text)
        case .hush?:
            let t = now()
            let r = speaker.stop()
            if r.was { stat("hush_ms", (now() - t) * 1000); log("hush") }
        case .state(let summary)?:
            talker?.setState(summary)
        case .chime(let kind)?:
            io?.playChime(kind)
        case .reloadVoiceprint?:
            if let verifier {
                Task {
                    let ok = await verifier.reload()
                    let clips = await verifier.clipCount
                    let centroids = await verifier.centroidCount
                    log("voiceprint reloaded (enrolled=\(ok), clips=\(clips), centroids=\(centroids))")
                }
            }
        case .enrollLast?:
            if let verifier {
                let audio = state.with { $0.lastUtteranceAudio }
                Task {
                    do {
                        let r = try await verifier.enroll(audio: audio, label: "live", domain: "room-mic")
                        log(String(format: "enrolled last utterance -> +%d clip(s), total=%d, centroids=%d, self_cos=%.3f", r.clipsAdded, r.totalClips, r.centroidCount, r.avgSelfCosine))
                        out.write(eventLine("face.voiceprint", ["enrolled": true, "clips": r.totalClips, "centroids": r.centroidCount, "self_cos": Double(r.avgSelfCosine)], node: o.node))
                    } catch {
                        log("enroll_last failed: \(error)")
                    }
                }
            }
        case .speakerThreshold(let th)?:
            if let verifier {
                Task {
                    await verifier.setThreshold(th)
                    log(String(format: "speaker threshold updated -> %.2f", th))
                }
            }
        case .transcribeWav(let reqId, let path, let verify, let th)?:
            Task {
                let ts = now()
                do {
                    let samples = try AudioConverter().resampleAudioFile(URL(fileURLWithPath: path))
                    async let txtTask = stt.transcribe(samples)
                    let svResult: SpeakerVerifyResult?
                    if verify, let verifier {
                        svResult = try? await verifier.verify(audio: samples)
                    } else {
                        svResult = nil
                    }
                    let txt = try await txtTask
                    let ms = (now() - ts) * 1000
                    var body: [String: Any] = ["req_id": reqId, "ok": true, "text": txt, "ms": Int(ms.rounded())]
                    if let sv = svResult {
                        let effTh: Float = th ?? o.speakerThreshold ?? 0.52
                        let accepted = !sv.enrolled || (sv.score >= effTh)
                        body["sv"] = [
                            "enrolled": sv.enrolled,
                            "accepted": accepted,
                            "score": Double(sv.score),
                            "threshold": Double(effTh),
                        ]
                    }
                    log(String(format: "warm transcribe_wav %.0f ms: %@", ms, String(txt.prefix(60))))
                    out.write(eventLine("face.transcribed", body, node: o.node))
                } catch {
                    log("warm transcribe_wav err: \(error)")
                    out.write(eventLine("face.transcribed", ["req_id": reqId, "ok": false, "text": "", "error": "\(error)"], node: o.node))
                }
            }
        case .synthWav(let reqId, let text, let outWav)?:
            Task {
                let ts = now()
                do {
                    let sents = sentences(text)
                    var all: [Float] = []
                    for s in (sents.isEmpty ? [text] : sents) {
                        let chunk = try await tts.synth(s)
                        all.append(contentsOf: chunk)
                    }
                    try writeWav(all, rate: TTS_SR, to: URL(fileURLWithPath: outWav))
                    let ms = (now() - ts) * 1000
                    log(String(format: "warm synth_wav %.0f ms (%d samples)", ms, all.count))
                    out.write(eventLine("face.synthesized", ["req_id": reqId, "ok": true, "out_wav": outWav, "ms": Int(ms.rounded())], node: o.node))
                } catch {
                    log("warm synth_wav err: \(error)")
                    out.write(eventLine("face.synthesized", ["req_id": reqId, "ok": false, "out_wav": outWav, "error": "\(error)"], node: o.node))
                }
            }
        case nil: break
        }
    }
    if !test {
        if let fs = sink as? FileSink {
            while speaker.speaking { Thread.sleep(forTimeInterval: 0.05) }
            try? fs.save()
        }
        log("stdin closed, exiting")
        exit(0)
    }  // the parent (entity run) is gone: so is the face
}

// the fast loop's ack while the slow mind thinks
if o.ackAfter > 0 {
    Task.detached {
        while true {
            try? await Task.sleep(nanoseconds: 50_000_000)
            let (due, text): (Bool, String?) = state.with { s in
                guard !s.acked, now() - s.heard > o.ackAfter else { return (false, nil) }
                s.acked = true
                return (s.lastSay < s.heard, s.talkerText)
            }
            if due && !speaker.speaking {
                let spoken = text ?? o.ack
                speaker.say(spoken)
                out.write(eventLine("face.said", ["text": spoken, "ack": true], node: o.node))
            }
        }
    }
}

// Keep the mouth warm while a reply is due. Measured: after ~6-10 s idle the Neural Engine
// path goes cold and the next first audio takes 0.5-1 s instead of ~50 ms. A tiny synth every 2 s,
// only between a turn and the mind's answer (at most 30 s), keeps it at ~50 ms.
Task.detached {
    var last = 0.0
    while true {
        try? await Task.sleep(nanoseconds: 250_000_000)
        let due = state.with { s in s.lastSay < s.heard && now() - s.heard < 30 }
        if due && now() - last > 2 && !speaker.speaking {
            last = now()
            _ = try? await tts.synth("Hm.")
        }
    }
}

// Keep cheap AUX/BT room speakers from auto-sleeping on silence (inaudible -72 dBFS 20 Hz pulse).
if !test, o.keepaliveS > 0, let io {
    let pulse: [Float] = (0..<(TTS_SR / 10)).map { i in 0.00025 * sinf(2 * .pi * 20 * Float(i) / Float(TTS_SR)) }
    Task.detached {
        var last = now()
        while true {
            try? await Task.sleep(nanoseconds: 5_000_000_000)
            if now() - last >= o.keepaliveS && !speaker.speaking {
                last = now()
                io.putSilent(pulse)
            }
        }
    }
}

// ---------------------------------------------------------------- ear

// Live non-blocking partial user transcript writer (~/.entity/cos/user_partial.json).
// Never blocks final STT: guarded by partialLock + sttPending == 0 + generation check.
let partialQueue = DispatchQueue(label: "entity.user.partial", qos: .utility)
let partialLock = NSLock()
var partialBusy = false
var partialGen = 0
let userPartialPath = FileManager.default.homeDirectoryForCurrentUser
    .appendingPathComponent(".entity/cos/user_partial.json")

func writeUserPartial(speaking: Bool, text: String) {
    let payload: [String: Any] = [
        "speaking": speaking,
        "text": text,
        "updated_at_ms": Int64(Date().timeIntervalSince1970 * 1000.0),
    ]
    partialQueue.async {
        guard let data = try? JSONSerialization.data(withJSONObject: payload) else { return }
        let dir = userPartialPath.deletingLastPathComponent()
        try? FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        let tmp = dir.appendingPathComponent(".user_partial.json.tmp")
        if (try? data.write(to: tmp, options: .atomic)) != nil {
            _ = rename(tmp.path, userPartialPath.path)
        }
    }
}

let (sttJobs, sttCont) = AsyncStream<(audio: [Float], tEnd: Double, tDetect: Double, barge: Bool, recentTts: Bool, heardBefore: String, prob: Float?)>.makeStream()
Task.detached {
    for await j in sttJobs {
        if j.audio.isEmpty { _ = try? await stt.transcribe([Float](repeating: 0, count: SR / 2)); continue }
        do {
            // Utterance-level energy gate: drop near-silence / faint distant noise before STT
            // so multilingual ASR (Phonon-2.5) never hallucinates gibberish on low-SNR room audio.
            var peakWinRms: Float = 0
            let win = 320  // 20 ms
            var wi = 0
            while wi + win <= j.audio.count {
                var sq: Float = 0
                for k in wi..<(wi + win) { sq += j.audio[k] * j.audio[k] }
                let r = sqrtf(sq / Float(win))
                if r > peakWinRms { peakWinRms = r }
                wi += win
            }
            let minUtterancePeakRms: Float = max(0.0045, o.idleMinRms * 1.5)
            if peakWinRms < minUtterancePeakRms {
                log(String(format: "dropped low-energy noise (peak_rms=%.4f < %.4f, %d ms)", peakWinRms, minUtterancePeakRms, j.audio.count * 1000 / SR))
                state.with { $0.sttPending -= 1 }
                continue
            }
            // Keep latest utterance buffer (capped at 15 s) for instant live `enroll_last` refinement.
            state.with { $0.lastUtteranceAudio = Array(j.audio.suffix(SR * 15)) }
            // Run STT and CAM++ speaker verification in parallel so speaker auth adds ~0 ms to latency!
            async let textTask = stt.transcribe(j.audio)
            async let verifyTask: SpeakerVerifyResult? = {
                guard let verifier else { return nil }
                return try? await verifier.verify(audio: j.audio, isBargeIn: j.barge, recentTts: j.recentTts)
            }()
            let text = try await textTask
            let vres = await verifyTask
            let t = now()
            let total = (t - j.tEnd) * 1000, compute = (t - j.tDetect) * 1000
            if let vres, vres.enrolled {
                stat("verify_ms", vres.latencyMs)
                if !vres.accepted {
                    var rej: [String: Any] = [
                        "text": text,
                        "speaker_score": (Double(vres.score) * 1000).rounded() / 1000,
                        "centroid_score": (Double(vres.centroidScore) * 1000).rounded() / 1000,
                        "best_clip_score": (Double(vres.bestClipScore) * 1000).rounded() / 1000,
                        "threshold": (Double(vres.effectiveThreshold) * 100).rounded() / 100,
                        "audio_ms": j.audio.count * 1000 / SR,
                        "verify_ms": Int(vres.latencyMs.rounded()),
                    ]
                    if j.barge { rej["barge_in"] = true }
                    out.write(eventLine("you.rejected", rej, node: o.node))
                    log(String(format: "rejected non-owner speaker (cos=%.3f < %.2f, %.0f ms): %@",
                               vres.score, vres.effectiveThreshold, vres.latencyMs, "\"\(text)\""))
                    state.with { $0.sttPending -= 1 }
                    continue
                }
            }
            if !text.isEmpty {
                lampUdp?.send("voice thinking\n")
                var body: [String: Any] = ["text": text, "audio_ms": j.audio.count * 1000 / SR, "latency_ms": Int(total.rounded())]
                if let vres, vres.enrolled {
                    body["speaker_score"] = (Double(vres.score) * 1000).rounded() / 1000
                    body["verify_ms"] = Int(vres.latencyMs.rounded())
                }
                if j.barge { body["barge_in"] = true; body["heard"] = j.heardBefore }
                out.write(eventLine("you.said", body, node: o.node))
                writeUserPartial(speaking: false, text: text)
                state.with { $0.heard = t; $0.acked = false; $0.talkerText = nil; $0.lastActivity = t }
                if let talker {
                    Task.detached {
                        let t1 = now()
                        let a = await talker.ack(for: text)
                        stat("talker_ms", (now() - t1) * 1000)
                        log(String(format: "talker %.0f ms: %@", (now() - t1) * 1000, a ?? "(none)"))
                        state.with { if !$0.acked { $0.talkerText = a } }
                    }
                }
            } else {
                writeUserPartial(speaking: false, text: "")
            }
            stat("eos_to_text_ms", total); stat("stt_ms", compute)
            statsLock.lock(); said.append(text); statsLock.unlock()
            let spkLog = (vres?.enrolled == true) ? String(format: ", spk=%.2f", vres!.score) : ""
            log(String(format: "heard %@  end-of-speech->text %.0f ms (stt %.0f ms%@%@)", "\"\(text)\"", total, compute,
                       j.prob.map { String(format: ", turn p=%.2f", $0) } ?? "", spkLog))
        } catch {
            log("stt error: \(error)")  // never let one bad turn kill the ear
        }
        state.with { $0.sttPending -= 1 }
    }
}

/// Ground truth from test files: when the first / last voiced sample of each file was fed.
final class Truth { var start: Double?, end: Double? }
let truth = Truth()

func wavBlocks(_ paths: [String], pace: Bool, gap: Double) throws -> AsyncStream<[Float]> {
    var audio: [Float] = [], starts = Set<Int>(), ends = Set<Int>()
    let lead = SR / 2, gap = Int(gap * Double(SR))
    for p in paths {
        let w = try AudioConverter().resampleAudioFile(URL(fileURLWithPath: p))
        let voiced = w.indices.filter { abs(w[$0]) > 0.01 }
        let base = audio.count + lead
        if let f = voiced.first, let l = voiced.last { starts.insert((base + f) / BLOCK); ends.insert((base + l) / BLOCK) }
        audio += [Float](repeating: 0, count: lead) + w + [Float](repeating: 0, count: gap)
    }
    return AsyncStream { c in
        Thread.detachNewThread {
            let t0 = now()
            var i = 0
            while i + BLOCK <= audio.count {
                if pace { let w = t0 + Double(i) / Double(SR) - now(); if w > 0 { Thread.sleep(forTimeInterval: w) } }
                if starts.contains(i / BLOCK) { truth.start = now() }
                if ends.contains(i / BLOCK) { truth.end = now() }  // a mic hands over a block when it ends
                c.yield(Array(audio[i..<i + BLOCK]))
                i += BLOCK
            }
            c.finish()
        }
    }
}

if test, let first = o.sayFirst {
    speaker.say(first)
    while !sink.busy { try await Task.sleep(nanoseconds: 10_000_000) }
}

let blocks: AsyncStream<[Float]> = test ? try wavBlocks(o.testWavs, pace: !o.fast, gap: o.gap) : (io?.blocks ?? AsyncStream { _ in })
if !test && (o.noMic || io == nil) { log("mic off: speaking only") } else if !test { log("listening (aec: \(activeAec.rawValue))") }

let turns = Turns(smart: smart, checkMs: o.checkMs, endMs: o.endMs, smartThreshold: o.smartThreshold)
var vadMs: [Double] = []
var tStart = 0.0, bargeHeard = "", barged = false, gateUntil = 0.0
var wasTalking = false, speakStartedAt = 0.0, lastTtsEndAt = 0.0, lastPartialAt = 0.0
for await b in blocks {
    let talking = speaker.speaking
    if talking && !wasTalking {
        speakStartedAt = now()
        // If the user is ALREADY mid-utterance when proactive TTS fires, yield to the user immediately
        // instead of wiping their in-progress utterance buffer!
        if turns.speaking {
            let r = speaker.stop()
            if r.was {
                barged = true; bargeHeard = r.heard
                out.write(eventLine("you.barged", ["heard": r.heard], node: o.node))
                log("barge-in: yielded proactive TTS to in-progress user speech")
            }
        }
    }
    if !talking && wasTalking {
        lastTtsEndAt = now()
        lampUdp?.send("voice idle\n")
    }
    wasTalking = talking
    if activeAec == .off && !test {
        if talking {
            gateUntil = now() + 0.35
            if turns.speaking { turns.reset() }
            continue
        }
        if now() < gateUntil {
            continue
        }
    }
    // Brief 350 ms onset arming grace for software AEC on a new utterance:
    // NEVER reset an already-active user turn, and keep pre-roll warm via `suppressStart`.
    let isSoftAec = (activeAec == .aec3 || activeAec == .localvqe || activeAec == .speex)
    let aecArmingGrace = talking && isSoftAec && !test && (now() - speakStartedAt < 0.35) && !turns.speaking
    let tv = now()
    let p = (try? vad(b)) ?? 0
    vadMs.append((now() - tv) * 1000)
    if let lampUdp, !talking, (p >= 0.42 || turns.speaking) {
        var s2: Float = 0
        for x in b { s2 += x * x }
        let micLvl = min(1.0, sqrtf(s2 / Float(max(1, b.count))) * 7.5)
        lampUdp.send(String(format: "voice listening %.3f\n", max(0.16, micLvl)), minInterval: 0.03)
    }
    let refRms = io?.currentRefRms ?? 0
    // WebRTC AEC3 achieves ~35 dB live suppression (~0.0006 floor), allowing effortless 96 ms desk barge-in.
    // Also apply lightweight residual guard whenever external system audio (YouTube/music) is playing via sysTap.
    let refRatio: Float = (activeAec == .aec3) ? 0.015 : 0.05
    let activeFarEnd = talking || ((io?.sysAecActive == true) && refRms > 0.006)
    let bargeRms: Float = (activeFarEnd && isSoftAec)
        ? max(talking ? o.bargeMinRms : (o.bargeMinRms * 0.75), refRms * refRatio)
        : o.idleMinRms
    let bargeN: Int? = talking ? o.bargeBlocks : (activeFarEnd ? o.bargeBlocks : nil)
    let vadOn: Float? = talking ? o.bargeOn : (activeFarEnd ? max(0.56, o.bargeOn - 0.06) : nil)
    switch turns.push(b, p, on: vadOn, startNOverride: bargeN, minRms: bargeRms, suppressStart: aecArmingGrace) {
    case .start?:
        tStart = now()
        lastPartialAt = tStart
        partialLock.lock(); partialGen += 1; partialLock.unlock()
        writeUserPartial(speaking: true, text: "")
        sttCont.yield(([], 0, 0, false, false, "", nil))  // empty job = wake the STT while they talk
        barged = false; bargeHeard = ""
        if talking {
            let r = speaker.stop()
            if r.was {
                barged = true; bargeHeard = r.heard
                out.write(eventLine("you.barged", ["heard": r.heard], node: o.node))
                // stop time measured from the first voiced sample (test) or the first speech block (mic)
                let from = (truth.start.map { tStart - $0 < 2 ? $0 : nil } ?? nil) ?? tStart - Double(o.bargeBlocks * BLOCK) / Double(SR)
                let ms = (now() - from) * 1000
                stat("barge_in_ms", ms)
                log(String(format: "barge-in: stopped speaking %.0f ms after speech began", ms))
            }
        }
    case .end(let audio, let n, let prob, _)?:
        let tn = now()
        partialLock.lock(); partialGen += 1; partialLock.unlock()
        let tEnd = truth.end.flatMap { $0 > tStart ? $0 : nil } ?? tn - Double(n * BLOCK) / Double(SR)
        let recentTts = talking || (tn - lastTtsEndAt < 2.0)
        state.with { $0.sttPending += 1 }
        sttCont.yield((audio, tEnd, tn, barged, recentTts, bargeHeard, prob))
    case nil:
        if turns.speaking, !test {
            let tn = now()
            if tn - lastPartialAt >= 0.40 {
                let buf = turns.currentAudio
                if buf.count >= (SR * 35 / 100), state.with({ $0.sttPending == 0 }) {
                    partialLock.lock()
                    let canRun = !partialBusy
                    let myGen = partialGen
                    if canRun { partialBusy = true }
                    partialLock.unlock()
                    if canRun {
                        lastPartialAt = tn
                        let snap = Array(buf.suffix(SR * 10))
                        Task.detached(priority: .utility) {
                            defer {
                                partialLock.lock()
                                partialBusy = false
                                partialLock.unlock()
                            }
                            if let txt = try? await stt.transcribe(snap), !txt.isEmpty {
                                partialLock.lock()
                                let stillLive = (myGen == partialGen)
                                partialLock.unlock()
                                if stillLive {
                                    writeUserPartial(speaking: true, text: txt)
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

// ---------------------------------------------------------------- test mode: drain, save, report

let deadline = now() + 20
while now() < deadline {
    let idle = state.with { $0.sttPending == 0 && now() - $0.lastActivity > 2.5 } && !speaker.speaking
    if idle { break }
    try await Task.sleep(nanoseconds: 50_000_000)
}
try (sink as? FileSink)?.save()

if o.metrics {
    func r(_ v: [Double]) -> [Int] { v.map { Int($0.rounded()) } }
    func med(_ v: [Double]) -> Double? { v.isEmpty ? nil : v.sorted()[v.count / 2] }
    let m: [String: Any] = [
        "utterances": said.count, "said": said,
        "turn": o.smartTurn ? "smart-turn-v3.2 (check \(o.checkMs) ms, max \(o.endMs) ms)" : "\(o.endMs) ms silence",
        "end_of_speech_to_text_ms": r(stats["eos_to_text_ms"]!),
        "stt_compute_ms": r(stats["stt_ms"]!),
        "smart_turn_ms_median": med(turns.turnMs).map { ($0 * 10).rounded() / 10 } as Any,
        "tts_first_audio_ms": r(speaker.ttfa),
        "barge_in_ms": r(stats["barge_in_ms"]!),
        "hush_ms": r(stats["hush_ms"]!),
        "talker_ms": r(stats["talker_ms"]!),
        "vad_ms_per_block_median": med(vadMs).map { ($0 * 100).rounded() / 100 } as Any,
        "peak_footprint_mb": peakFootprintMB(),
        "tts_wav": outURL?.path ?? "",
    ]
    let d = try JSONSerialization.data(withJSONObject: m, options: [.prettyPrinted, .sortedKeys])
    FileHandle.standardError.write(d + Data("\n".utf8))
}
exit(0)
