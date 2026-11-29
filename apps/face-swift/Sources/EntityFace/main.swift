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

struct Opts {
    var gpuTail = true, noMic = false, fast = false, metrics = false, fetch = false, smartTurn = true, talker = true
    var testWavs: [String] = [], transcribe: [String] = []
    var outWav: String?, sayFirst: String?
    var checkMs = 160, endMs = 1000, bargeOn: Float = 0.7, ackAfter = 1.2, gap = 2.5
    var ack = "One sec.", voice = "af_heart"
    var node = ProcessInfo.processInfo.environment["ENTITY_NODE"] ?? "mac"
}

let usage = """
    usage: entity-face [--no-mic] [--node N] [--voice af_heart] [--ack-after 1.2] [--ack "One sec."] [--no-talker]
                       [--no-smart-turn] [--turn-check-ms 160] [--end-ms 1000] [--barge-on 0.7]
                       [--test-wav F]... [--gap 2.5] [--out-wav F] [--say-first TEXT] [--fast] [--metrics]
                       [--fetch] [--transcribe F]...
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
        case "--turn-check-ms": o.checkMs = Int(val()) ?? 160
        case "--end-ms": o.endMs = Int(val()) ?? 1000; endSet = true
        case "--barge-on": o.bargeOn = Float(val()) ?? 0.7
        case "--ack-after": o.ackAfter = Double(val()) ?? 1.2
        case "--ack": o.ack = val()
        case "--voice": o.voice = val()
        case "--node": o.node = val()
        case "-h", "--help": print(usage); exit(0)
        case let x: log("unknown flag \(x)\n\(usage)"); exit(2)
        }
    }
    if !o.smartTurn && !endSet { o.endMs = 320 }  // v1's fixed silence
    return o
}

let o = parse()
AppLogger.minimumLevel = .warning
let test = !o.testWavs.isEmpty
let t0 = now()

// ---------------------------------------------------------------- one-shot modes

if o.fetch || !o.transcribe.isEmpty {
    _ = try await Models.hf(Models.vad)
    _ = try await Models.hf(Models.turn)
    let stt = try await Stt.load()
    if o.fetch { _ = try await Tts.load(voice: o.voice); log("models ready in \(Models.cache.path)") }
    for f in o.transcribe {
        let samples = try AudioConverter().resampleAudioFile(URL(fileURLWithPath: f))
        print(try await stt.transcribe(samples))
    }
    exit(0)
}

// ---------------------------------------------------------------- load

async let sttL = Stt.load()
async let ttsL = Tts.load(voice: o.voice, gpuTail: o.gpuTail)
let vad = try Vad(try await Models.hf(Models.vad))
let smart = o.smartTurn ? try SmartTurn(try await Models.hf(Models.turn)) : nil
let stt = try await sttL
let tts = try await ttsL
let talker: Talker? = o.talker && o.ackAfter > 0 ? makeTalker() : nil

let outURL = o.outWav.map { URL(fileURLWithPath: $0) } ?? (test ? FileManager.default.temporaryDirectory.appendingPathComponent("face-tts.wav") : nil)
let io: AudioIO? = outURL == nil ? try AudioIO(mic: !o.noMic) : nil
let sink: Sink = io ?? FileSink(outURL!)
let speaker = Speaker(tts, sink)
if o.ackAfter > 0 { await speaker.prepare([o.ack]) }
let out = Out()
log(String(format: "ready in %.1f s  (turn: %@, talker: %@, tts -> %@, echo cancel: %@)", now() - t0,
           o.smartTurn ? "smart turn v3.2" : "\(o.endMs) ms silence", talker == nil ? "off" : "foundation models",
           outURL?.path ?? "speakers", io != nil && !o.noMic ? "on" : "off"))

// ---------------------------------------------------------------- shared state

final class State {
    let lock = NSLock()
    var lastSay = 0.0, heard = 0.0, acked = true, lastActivity = now()
    var talkerText: String?
    var sttPending = 0
    func with<T>(_ f: (State) -> T) -> T { lock.lock(); defer { lock.unlock() }; return f(self) }
}
let state = State()
var stats: [String: [Double]] = ["eos_to_text_ms": [], "stt_ms": [], "barge_in_ms": [], "hush_ms": [], "talker_ms": []]
var said: [String] = []
let statsLock = NSLock()
func stat(_ k: String, _ v: Double) { statsLock.lock(); stats[k, default: []].append(v); statsLock.unlock() }

// ---------------------------------------------------------------- mouth: stdin → say / hush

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
        case nil: break
        }
    }
    if !test { log("stdin closed, exiting"); exit(0) }  // the parent (entity run) is gone: so is the face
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
            if due && !speaker.speaking { speaker.say(text ?? o.ack) }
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

// ---------------------------------------------------------------- ear

let (sttJobs, sttCont) = AsyncStream<(audio: [Float], tEnd: Double, tDetect: Double, barge: Bool, heardBefore: String, prob: Float?)>.makeStream()
Task.detached {
    for await j in sttJobs {
        if j.audio.isEmpty { _ = try? await stt.transcribe([Float](repeating: 0, count: SR / 2)); continue }
        do {
            let text = try await stt.transcribe(j.audio)
            let t = now()
            let total = (t - j.tEnd) * 1000, compute = (t - j.tDetect) * 1000
            if !text.isEmpty {
                var body: [String: Any] = ["text": text, "audio_ms": j.audio.count * 1000 / SR, "latency_ms": Int(total.rounded())]
                if j.barge { body["barge_in"] = true; body["heard"] = j.heardBefore }
                out.write(eventLine("you.said", body, node: o.node))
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
            }
            stat("eos_to_text_ms", total); stat("stt_ms", compute)
            statsLock.lock(); said.append(text); statsLock.unlock()
            log(String(format: "heard %@  end-of-speech->text %.0f ms (stt %.0f ms%@)", "\"\(text)\"", total, compute,
                       j.prob.map { String(format: ", turn p=%.2f", $0) } ?? ""))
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
if !test && (o.noMic || io == nil) { log("mic off: speaking only") } else if !test { log("listening (echo-cancelled)") }

let turns = Turns(smart: smart, checkMs: o.checkMs, endMs: o.endMs)
var vadMs: [Double] = []
var tStart = 0.0, bargeHeard = "", barged = false
for await b in blocks {
    let tv = now()
    let p = (try? vad(b)) ?? 0
    vadMs.append((now() - tv) * 1000)
    let talking = speaker.speaking
    switch turns.push(b, p, on: talking ? o.bargeOn : nil) {
    case .start?:
        tStart = now()
        sttCont.yield(([], 0, 0, false, "", nil))  // empty job = wake the STT while they talk
        barged = false; bargeHeard = ""
        if talking {
            let r = speaker.stop()
            if r.was {
                barged = true; bargeHeard = r.heard
                // stop time measured from the first voiced sample (test) or the first speech block (mic)
                let from = (truth.start.map { tStart - $0 < 2 ? $0 : nil } ?? nil) ?? tStart - Double(3 * BLOCK) / Double(SR)
                let ms = (now() - from) * 1000
                stat("barge_in_ms", ms)
                log(String(format: "barge-in: stopped speaking %.0f ms after speech began", ms))
            }
        }
    case .end(let audio, let n, let prob, _)?:
        let tn = now()
        let tEnd = truth.end.flatMap { $0 > tStart ? $0 : nil } ?? tn - Double(n * BLOCK) / Double(SR)
        state.with { $0.sttPending += 1 }
        sttCont.yield((audio, tEnd, tn, barged, bargeHeard, prob))
    case nil: break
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
