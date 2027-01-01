// Local CoreML speaker verification / voiceprint gate powered by FluidAudio's CAM++ (192-d).
// Runs in parallel with STT (~15-30 ms on Apple Silicon) to reject YouTube voices and other speakers
// in the room while allowing always-on no-wake-word operation for the enrolled owner.
import FluidAudio
import Foundation

public struct VoiceprintClip: Codable, Sendable {
    public let id: String
    public let createdAt: String
    public let durationMs: Int
    public let label: String
    public let domain: String?
    public let embedding: [Float]

    public init(id: String, createdAt: String, durationMs: Int, label: String, domain: String? = nil, embedding: [Float]) {
        self.id = id
        self.createdAt = createdAt
        self.durationMs = durationMs
        self.label = label
        self.domain = domain
        self.embedding = embedding
    }
}

public struct VoiceprintProfile: Codable, Sendable {
    public var version: Int = 2
    public var model: String = "campplus-192"
    public var owner: String = "aryan"
    public var threshold: Float = 0.52
    public var centroid: [Float]
    public var centroids: [[Float]]?
    public var centroidDomains: [String]?
    public var clips: [VoiceprintClip]

    public init(
        version: Int = 2,
        model: String = "campplus-192",
        owner: String = "aryan",
        threshold: Float = 0.52,
        centroid: [Float],
        centroids: [[Float]]? = nil,
        centroidDomains: [String]? = nil,
        clips: [VoiceprintClip]
    ) {
        self.version = version
        self.model = model
        self.owner = owner
        self.threshold = threshold
        self.centroid = centroid
        self.centroids = centroids
        self.centroidDomains = centroidDomains
        self.clips = clips
    }
}

public struct SpeakerVerifyResult: Sendable {
    public let enrolled: Bool
    public let accepted: Bool
    public let score: Float
    public let centroidScore: Float
    public let bestClipScore: Float
    public let effectiveThreshold: Float
    public let latencyMs: Double
}

public actor SpeakerVerifier {
    public static let defaultPath: URL = {
        FileManager.default.homeDirectoryForCurrentUser
            .appendingPathComponent(".entity/cos/voiceprint.json")
    }()

    private let embedder: CampPlusEmbedder
    public let profileURL: URL
    private var profile: VoiceprintProfile?
    private var thresholdOverride: Float?

    public init(embedder: CampPlusEmbedder, profileURL: URL, thresholdOverride: Float? = nil) {
        self.embedder = embedder
        self.profileURL = profileURL
        self.thresholdOverride = thresholdOverride
        self.profile = Self.loadProfile(from: profileURL)
    }

    public static func load(profileURL: URL, thresholdOverride: Float? = nil) async throws -> SpeakerVerifier {
        let emb = try await CampPlusEmbedder.load()
        // Warm CoreML graph once so first real utterance runs fast (~20 ms).
        _ = try? await emb.embed(audio: (0..<SR).map { _ in Float.random(in: -1e-3...1e-3) })
        return SpeakerVerifier(embedder: emb, profileURL: profileURL, thresholdOverride: thresholdOverride)
    }

    private static func loadProfile(from url: URL) -> VoiceprintProfile? {
        guard let data = try? Data(contentsOf: url),
              let p = try? JSONDecoder().decode(VoiceprintProfile.self, from: data),
              !Self.effectiveCentroids(for: p).isEmpty else {
            return nil
        }
        return p
    }

    /// Infer acoustic domain for a clip (explicit `domain` if present, otherwise heuristic from `label`).
    public static func inferDomain(label: String, explicitDomain: String? = nil) -> String {
        if let d = explicitDomain?.trimmingCharacters(in: .whitespacesAndNewlines), !d.isEmpty {
            return d.lowercased()
        }
        let lower = label.lowercased()
        if lower.contains("_sip") || lower.hasPrefix("sip") || lower.contains("phone") || lower.contains("tel") {
            return "phone"
        }
        if lower.hasPrefix("room-mic") || lower.hasPrefix("room_mic") || lower.hasPrefix("mic") || lower.hasPrefix("live") {
            return "room-mic"
        }
        if lower.hasPrefix("near-field") || lower.hasPrefix("near_field") || lower.contains("headset") || lower.contains("airpods") {
            return "near-field"
        }
        return "voice-memo"
    }

    /// Return all valid 192-d centroids for a profile (backward-compatible with single-centroid v1 profiles).
    public static func effectiveCentroids(for profile: VoiceprintProfile) -> [[Float]] {
        let dim = CampPlusEmbedder.embeddingDim
        if let cs = profile.centroids {
            let valid = cs.filter { $0.count == dim }
            if !valid.isEmpty { return valid }
        }
        if profile.centroid.count == dim {
            return [profile.centroid]
        }
        return []
    }

    /// Compute (blended, maxCentroidScore, bestClipScore) for an embedding against a multi-centroid profile.
    public static func scoreEmbedding(_ emb: [Float], against profile: VoiceprintProfile) -> (score: Float, centroidScore: Float, bestClipScore: Float) {
        let centroids = Self.effectiveCentroids(for: profile)
        let cScore = centroids.map { CampPlusEmbedder.cosine(emb, $0) }.max() ?? 0
        var bestClip: Float = cScore
        if !profile.clips.isEmpty {
            bestClip = profile.clips.map { CampPlusEmbedder.cosine(emb, $0.embedding) }.max() ?? cScore
        }
        let blended = max(0.4 * cScore + 0.6 * bestClip, bestClip - 0.04)
        return (blended, cScore, bestClip)
    }

    public var isEnrolled: Bool { profile != nil }
    public var clipCount: Int { profile?.clips.count ?? 0 }
    public var centroidCount: Int { profile.map { Self.effectiveCentroids(for: $0).count } ?? 0 }
    public var currentThreshold: Float { thresholdOverride ?? profile?.threshold ?? 0.52 }

    public func setThreshold(_ t: Float) {
        thresholdOverride = max(0.15, min(0.85, t))
    }

    public func reload() -> Bool {
        self.profile = Self.loadProfile(from: profileURL)
        return self.profile != nil
    }

    /// Verify a 16 kHz mono utterance against the enrolled voiceprint.
    public func verify(audio: [Float], isBargeIn: Bool = false, recentTts: Bool = false) async throws -> SpeakerVerifyResult {
        guard let p = profile else {
            return SpeakerVerifyResult(
                enrolled: false, accepted: true, score: 1.0,
                centroidScore: 1.0, bestClipScore: 1.0,
                effectiveThreshold: currentThreshold, latencyMs: 0
            )
        }
        let trimmed = Self.trimSilence(audio)
        let speech = trimmed.count >= 4000 ? trimmed : audio
        let t0 = now()
        // Match enrollment's 3.5s voiced-window distribution: for long utterances (>4.5s),
        // evaluate up to 4 high-energy 3.5s windows so internal pauses/breaths never dilute CMN.
        var windows: [[Float]] = []
        if speech.count > Int(Double(SR) * 4.5) {
            let win = Int(Double(SR) * 3.5)
            let hop = max(SR, (speech.count - win) / 3)
            var i = 0
            while i + win <= speech.count && windows.count < 4 {
                windows.append(Array(speech[i..<(i + win)]))
                i += hop
            }
        }
        if windows.isEmpty {
            windows.append(speech.count >= 8000 ? speech : Self.padToMin(speech, minSamples: 8000))
        }
        var bestBlended: Float = -1
        var bestCScore: Float = -1
        var bestClip: Float = -1
        for w in windows {
            let emb = try await embedder.embed(audio: w)
            let (blended, cScore, clipScore) = Self.scoreEmbedding(emb, against: p)
            if blended > bestBlended {
                bestBlended = blended
                bestCScore = cScore
                bestClip = clipScore
            }
        }
        let ms = (now() - t0) * 1000.0

        let (blended, cScore) = (bestBlended, bestCScore)
        let baseThresh = currentThreshold
        // Short utterances (< 1.2s) and AEC3 double-talk / post-TTS utterances have lower CAM++ cosine
        // due to fewer frames and spectral echo suppression; grant calibrated margins to avoid false rejects.
        var margin: Float = 0
        if speech.count < Int(Double(SR) * 1.2) { margin += 0.08 }
        if isBargeIn || recentTts { margin += 0.10 }
        let effThresh = max(0.22, baseThresh - min(0.16, margin))
        return SpeakerVerifyResult(
            enrolled: true,
            accepted: blended >= effThresh,
            score: blended,
            centroidScore: cScore,
            bestClipScore: bestClip,
            effectiveThreshold: effThresh,
            latencyMs: ms
        )
    }

    /// Enroll one or more 16 kHz mono speech segments into the voiceprint JSON.
    public func enroll(
        audio: [Float],
        label: String = "mic",
        domain: String? = nil,
        replace: Bool = false,
        replaceDomain: Bool = false
    ) async throws -> (clipsAdded: Int, totalClips: Int, centroidCount: Int, avgSelfCosine: Float) {
        let speech = Self.trimSilence(audio)
        guard speech.count >= 8000 else {
            throw FaceError("enrollment clip too short (<0.5 s of voiced audio)")
        }

        let resolvedDomain = Self.inferDomain(label: label, explicitDomain: domain)

        // Split long enrollment clips (>= 6s) into overlapping ~3.5s chunks for stronger multi-prototype coverage.
        // Allow up to 10 chunks (~25-30s of speech) so a full room-mic enrollment is well-represented.
        var chunks: [[Float]] = []
        if speech.count >= SR * 6 {
            let win = Int(Double(SR) * 3.5)
            let hop = Int(Double(SR) * 2.2)
            var i = 0
            while i + SR * 2 <= speech.count && chunks.count < 10 {
                let end = min(speech.count, i + win)
                chunks.append(Array(speech[i..<end]))
                i += hop
            }
        } else {
            chunks.append(speech)
        }

        let iso = ISO8601DateFormatter().string(from: Date())
        var rawClips: [VoiceprintClip] = []
        for (idx, chunk) in chunks.enumerated() {
            // Skip low-energy / silence-dominated chunks so AEC3 startup noise never pollutes the centroid.
            let chunkRms = sqrt(chunk.reduce(0.0) { $0 + Double($1) * Double($1) } / Double(max(1, chunk.count)))
            if chunks.count > 1 && chunkRms < 0.008 { continue }
            let emb = try await embedder.embed(audio: chunk)
            let clip = VoiceprintClip(
                id: ulid(),
                createdAt: iso,
                durationMs: chunk.count * 1000 / SR,
                label: chunks.count > 1 ? "\(label)-\(idx + 1)" : label,
                domain: resolvedDomain,
                embedding: emb
            )
            rawClips.append(clip)
        }
        // Outlier rejection: if >=4 chunks were enrolled, drop any chunk whose cosine to the provisional
        // centroid is < 0.55 (catches startup noise / background coughs / non-speech).
        var newClips = rawClips
        if rawClips.count >= 4 {
            let prov = Self.computeCentroid(rawClips.map(\.embedding))
            let filtered = rawClips.filter { CampPlusEmbedder.cosine($0.embedding, prov) >= 0.55 }
            if !filtered.isEmpty { newClips = filtered }
        }

        var existing: [VoiceprintClip]
        if replace {
            existing = []
        } else if replaceDomain {
            existing = (profile?.clips ?? []).filter {
                Self.inferDomain(label: $0.label, explicitDomain: $0.domain) != resolvedDomain
            }
        } else {
            existing = profile?.clips ?? []
        }
        existing.append(contentsOf: newClips)

        // Group clips by domain and cap at 12 clips per domain so no single domain evicts others.
        var byDomain: [String: [VoiceprintClip]] = [:]
        for clip in existing {
            let d = Self.inferDomain(label: clip.label, explicitDomain: clip.domain)
            byDomain[d, default: []].append(clip)
        }
        let sortedDomains = byDomain.keys.sorted()
        var trimmedClips: [VoiceprintClip] = []
        var domainCentroids: [[Float]] = []
        for d in sortedDomains {
            let group = Array((byDomain[d] ?? []).suffix(12))
            trimmedClips.append(contentsOf: group)
            domainCentroids.append(Self.computeCentroid(group.map(\.embedding)))
        }

        let globalCentroid = Self.computeCentroid(trimmedClips.map(\.embedding))
        let thresh = thresholdOverride ?? profile?.threshold ?? 0.52
        let updated = VoiceprintProfile(
            version: 2,
            model: "campplus-192",
            owner: profile?.owner ?? "aryan",
            threshold: thresh,
            centroid: globalCentroid,
            centroids: domainCentroids,
            centroidDomains: sortedDomains,
            clips: trimmedClips
        )
        try Self.saveProfile(updated, to: profileURL)
        self.profile = updated

        let domainCentroid = domainCentroids[sortedDomains.firstIndex(of: resolvedDomain) ?? 0]
        let sims = newClips.map { CampPlusEmbedder.cosine($0.embedding, domainCentroid) }
        let avgSim = sims.reduce(0, +) / Float(max(1, sims.count))
        return (newClips.count, trimmedClips.count, domainCentroids.count, avgSim)
    }

    public func embedRaw(audio: [Float]) async throws -> [Float] {
        let speech = Self.trimSilence(audio)
        let input = speech.count >= 8000 ? speech : Self.padToMin(speech.isEmpty ? audio : speech, minSamples: 8000)
        return try await embedder.embed(audio: input)
    }

    private static func computeCentroid(_ vectors: [[Float]]) -> [Float] {
        var sum = [Float](repeating: 0, count: CampPlusEmbedder.embeddingDim)
        for v in vectors where v.count == sum.count {
            for i in 0..<sum.count { sum[i] += v[i] }
        }
        let norm = max(sqrt(sum.reduce(0) { $0 + $1 * $1 }), 1e-9)
        return sum.map { $0 / norm }
    }

    private static func saveProfile(_ p: VoiceprintProfile, to url: URL) throws {
        let dir = url.deletingLastPathComponent()
        try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        let enc = JSONEncoder()
        enc.outputFormatting = [.prettyPrinted, .sortedKeys]
        let data = try enc.encode(p)
        let tmp = url.appendingPathExtension("tmp")
        try data.write(to: tmp, options: .atomic)
        _ = try? FileManager.default.replaceItemAt(url, withItemAt: tmp)
        if !FileManager.default.fileExists(atPath: url.path) {
            try data.write(to: url, options: .atomic)
        }
    }

    /// Lightweight RMS energy trim so leading/trailing silence doesn't dilute the speaker embedding.
    private static func trimSilence(_ audio: [Float]) -> [Float] {
        guard audio.count > 1600 else { return audio }
        let win = 320 // 20 ms
        var energies: [Float] = []
        energies.reserveCapacity(audio.count / win)
        var peak: Float = 0
        var i = 0
        while i + win <= audio.count {
            var sq: Float = 0
            for j in i..<(i + win) { sq += audio[j] * audio[j] }
            let rms = sqrtf(sq / Float(win))
            energies.append(rms)
            if rms > peak { peak = rms }
            i += win
        }
        guard peak > 0.002 else { return audio }
        let gate = max(0.004, peak * 0.08)
        var out: [Float] = []
        out.reserveCapacity(audio.count)
        for (idx, rms) in energies.enumerated() where rms >= gate {
            let s = idx * win
            out.append(contentsOf: audio[s..<(s + win)])
        }
        return out.count >= 4000 ? out : audio
    }

    private static func padToMin(_ audio: [Float], minSamples: Int) -> [Float] {
        guard !audio.isEmpty, audio.count < minSamples else { return audio }
        var out = audio
        while out.count < minSamples {
            let need = min(audio.count, minSamples - out.count)
            out.append(contentsOf: audio[0..<need])
        }
        return out
    }
}
