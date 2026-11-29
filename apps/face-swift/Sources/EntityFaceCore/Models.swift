// Model files live in ~/.cache/entity-face on macOS (ENTITY_FACE_CACHE), or Library/Caches/entity-face on iOS,
// outside iCloud-synced directories and never in git:
//   silero-vad-coreml/        Silero VAD v6, 32 ms frames          ~1 MB
//   smart-turn-v3.2/          Smart Turn v3.2 CoreML (BSD-2)        ~17 MB
//   fluid/                    FluidAudio: Parakeet TDT v3 int8 + Kokoro ANE v3
import CoreML
import Foundation

public enum Models {
    public static let cache: URL = {
        if let p = ProcessInfo.processInfo.environment["ENTITY_FACE_CACHE"], !p.isEmpty {
            return URL(fileURLWithPath: p)
        }
        #if os(iOS)
        let base = FileManager.default.urls(for: .cachesDirectory, in: .userDomainMask).first
            ?? FileManager.default.temporaryDirectory
        return base.appendingPathComponent("entity-face")
        #else
        return FileManager.default.homeDirectoryForCurrentUser.appendingPathComponent(".cache/entity-face")
        #endif
    }()
    public static var fluid: URL { cache.appendingPathComponent("fluid") }

    public static let vad = (repo: "FluidInference/silero-vad-coreml", path: "silero-vad-unified-v6.0.0.mlmodelc", dir: "silero-vad-coreml")
    public static let turn = (repo: "aufklarer/Smart-Turn-v3.2-CoreML", path: "smart_turn.mlmodelc", dir: "smart-turn-v3.2")

    public static func isCached(_ m: (repo: String, path: String, dir: String)) -> Bool {
        let target = cache.appendingPathComponent(m.dir).appendingPathComponent(m.path)
        return FileManager.default.fileExists(atPath: target.path)
    }

    /// A directory from a Hugging Face repo, fetched once (into `<cache>/<dir>/<path>`).
    public static func hf(_ m: (repo: String, path: String, dir: String)) async throws -> URL {
        let target = cache.appendingPathComponent(m.dir).appendingPathComponent(m.path)
        if FileManager.default.fileExists(atPath: target.path) { return target }
        log("downloading \(m.repo)/\(m.path) …")
        let api = URL(string: "https://huggingface.co/api/models/\(m.repo)/tree/main/\(m.path)?recursive=1")!
        let (d, _) = try await URLSession.shared.data(from: api)
        guard let items = try JSONSerialization.jsonObject(with: d) as? [[String: Any]] else { throw FaceError("bad listing for \(m.repo)") }
        let tmp = target.appendingPathExtension("part")
        try? FileManager.default.removeItem(at: tmp)
        for it in items where (it["type"] as? String) == "file" {
            guard let p = it["path"] as? String else { continue }
            let rel = String(p.dropFirst(m.path.count + 1))
            let (data, resp) = try await URLSession.shared.data(from: URL(string: "https://huggingface.co/\(m.repo)/resolve/main/\(p)")!)
            guard (resp as? HTTPURLResponse)?.statusCode == 200 else { throw FaceError("download failed: \(p)") }
            let dst = tmp.appendingPathComponent(rel)
            try FileManager.default.createDirectory(at: dst.deletingLastPathComponent(), withIntermediateDirectories: true)
            try data.write(to: dst)
        }
        try FileManager.default.createDirectory(at: target.deletingLastPathComponent(), withIntermediateDirectories: true)
        try FileManager.default.moveItem(at: tmp, to: target)
        return target
    }

    public static func load(_ url: URL, units: MLComputeUnits) throws -> MLModel {
        let c = MLModelConfiguration()
        c.computeUnits = units
        return try MLModel(contentsOf: url, configuration: c)
    }
}

public struct FaceError: Error, CustomStringConvertible, LocalizedError {
    public let description: String
    public var errorDescription: String? { description }
    public init(_ s: String) { description = s }
}

/// Peak memory footprint of this process, in MB (what Activity Monitor calls "Memory").
public func peakFootprintMB() -> Int {
    var info = task_vm_info_data_t()
    var count = mach_msg_type_number_t(MemoryLayout<task_vm_info_data_t>.size / MemoryLayout<natural_t>.size)
    let kr = withUnsafeMutablePointer(to: &info) {
        $0.withMemoryRebound(to: integer_t.self, capacity: Int(count)) { task_info(mach_task_self_, task_flavor_t(TASK_VM_INFO), $0, &count) }
    }
    return kr == KERN_SUCCESS ? Int(info.ledger_phys_footprint_peak / 1_048_576) : -1
}
