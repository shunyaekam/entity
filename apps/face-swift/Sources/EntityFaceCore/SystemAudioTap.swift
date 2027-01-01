// System-wide macOS playback audio tap (CoreAudio Process Tap, macOS 14.2+) & Output Device utilities.
// Supports:
//   1. Exclusive per-app output device routing (e.g. Entity TTS -> External Headphones / AUX while
//      macOS default audio plays through MacBook Pro Speakers).
//   2. Self-excluding Process Tap (`excludeSelf: true`) feeding Stage 2 of Dual WebRTC AEC3 so
//      YouTube/Chrome/Spotify on MacBook Pro Speakers AND Entity TTS on AUX are cancelled independently
//      with separate acoustic impulse responses simultaneously!
#if os(macOS)
import CoreAudio
import Foundation

public struct AudioOutputDeviceInfo: Sendable {
    public let id: AudioDeviceID
    public let name: String
    public let uid: String
    public let sampleRate: Double
}

public enum AudioDeviceRouter {
    public static func allOutputDevices() -> [AudioOutputDeviceInfo] {
        var addr = AudioObjectPropertyAddress(
            mSelector: kAudioHardwarePropertyDevices,
            mScope: kAudioObjectPropertyScopeGlobal,
            mElement: kAudioObjectPropertyElementMain
        )
        var sz: UInt32 = 0
        guard AudioObjectGetPropertyDataSize(AudioObjectID(kAudioObjectSystemObject), &addr, 0, nil, &sz) == noErr, sz > 0 else {
            return []
        }
        var ids = [AudioDeviceID](repeating: 0, count: Int(sz) / MemoryLayout<AudioDeviceID>.size)
        guard AudioObjectGetPropertyData(AudioObjectID(kAudioObjectSystemObject), &addr, 0, nil, &sz, &ids) == noErr else {
            return []
        }
        var out: [AudioOutputDeviceInfo] = []
        for id in ids {
            guard outputChannelCount(id) > 0 else { continue }
            let name = stringProp(id, kAudioDevicePropertyDeviceNameCFString)
            let uid = stringProp(id, kAudioDevicePropertyDeviceUID)
            var sr: Float64 = 44100.0
            var srSz = UInt32(MemoryLayout<Float64>.size)
            var srAddr = AudioObjectPropertyAddress(
                mSelector: kAudioDevicePropertyNominalSampleRate,
                mScope: kAudioObjectPropertyScopeGlobal,
                mElement: kAudioObjectPropertyElementMain
            )
            _ = AudioObjectGetPropertyData(id, &srAddr, 0, nil, &srSz, &sr)
            out.append(AudioOutputDeviceInfo(id: id, name: name, uid: uid, sampleRate: sr))
        }
        return out
    }

    public static func findOutputDevice(matching query: String) -> AudioOutputDeviceInfo? {
        let q = query.trimmingCharacters(in: .whitespacesAndNewlines).lowercased()
        if q.isEmpty || q == "default" || q == "system" { return nil }
        let devices = allOutputDevices()
        // Friendly aliases
        if q == "aux" || q == "headphones" || q == "external" {
            if let d = devices.first(where: { $0.uid == "BuiltInHeadphoneOutputDevice" || $0.name.lowercased().contains("external headphones") }) {
                return d
            }
        }
        if q == "speakers" || q == "builtin" || q == "macbook" {
            if let d = devices.first(where: { $0.uid == "BuiltInSpeakerDevice" || $0.name.lowercased().contains("macbook") }) {
                return d
            }
        }
        // Exact UID or case-insensitive name/UID substring match
        if let d = devices.first(where: { $0.uid.lowercased() == q || $0.name.lowercased() == q }) {
            return d
        }
        return devices.first(where: { $0.name.lowercased().contains(q) || $0.uid.lowercased().contains(q) })
    }

    public static func defaultOutputUID() -> String? {
        var devID = AudioObjectID(kAudioObjectUnknown)
        var sz = UInt32(MemoryLayout<AudioObjectID>.size)
        var addr = AudioObjectPropertyAddress(
            mSelector: kAudioHardwarePropertyDefaultOutputDevice,
            mScope: kAudioObjectPropertyScopeGlobal,
            mElement: kAudioObjectPropertyElementMain
        )
        guard AudioObjectGetPropertyData(AudioObjectID(kAudioObjectSystemObject), &addr, 0, nil, &sz, &devID) == noErr,
              devID != kAudioObjectUnknown else { return nil }
        let uid = stringProp(devID, kAudioDevicePropertyDeviceUID)
        return uid.isEmpty ? nil : uid
    }

    public static func currentProcessAudioObjectID() -> AudioObjectID? {
        var pid = getpid()
        var procObj = AudioObjectID(kAudioObjectUnknown)
        var procSz = UInt32(MemoryLayout<AudioObjectID>.size)
        var procAddr = AudioObjectPropertyAddress(
            mSelector: kAudioHardwarePropertyTranslatePIDToProcessObject,
            mScope: kAudioObjectPropertyScopeGlobal,
            mElement: kAudioObjectPropertyElementMain
        )
        let err = AudioObjectGetPropertyData(
            AudioObjectID(kAudioObjectSystemObject),
            &procAddr,
            UInt32(MemoryLayout<pid_t>.size),
            &pid,
            &procSz,
            &procObj
        )
        guard err == noErr, procObj != kAudioObjectUnknown else { return nil }
        return procObj
    }

    private static func stringProp(_ id: AudioObjectID, _ sel: AudioObjectPropertySelector) -> String {
        var addr = AudioObjectPropertyAddress(
            mSelector: sel,
            mScope: kAudioObjectPropertyScopeGlobal,
            mElement: kAudioObjectPropertyElementMain
        )
        var ref: Unmanaged<CFString>?
        var sz = UInt32(MemoryLayout<Unmanaged<CFString>?>.size)
        guard AudioObjectGetPropertyData(id, &addr, 0, nil, &sz, &ref) == noErr,
              let s = ref?.takeRetainedValue() as String? else { return "" }
        return s
    }

    private static func outputChannelCount(_ id: AudioDeviceID) -> Int {
        var addr = AudioObjectPropertyAddress(
            mSelector: kAudioDevicePropertyStreamConfiguration,
            mScope: kAudioDevicePropertyScopeOutput,
            mElement: kAudioObjectPropertyElementMain
        )
        var sz: UInt32 = 0
        guard AudioObjectGetPropertyDataSize(id, &addr, 0, nil, &sz) == noErr, sz > 0 else { return 0 }
        let raw = UnsafeMutableRawPointer.allocate(byteCount: Int(sz), alignment: MemoryLayout<AudioBufferList>.alignment)
        defer { raw.deallocate() }
        let abl = raw.bindMemory(to: AudioBufferList.self, capacity: 1)
        guard AudioObjectGetPropertyData(id, &addr, 0, nil, &sz, abl) == noErr else { return 0 }
        return UnsafeMutableAudioBufferListPointer(abl).reduce(0) { $0 + Int($1.mNumberChannels) }
    }
}

@available(macOS 14.2, *)
public final class SystemAudioTap {
    public typealias Callback = (_ samples: UnsafePointer<Float>, _ count: Int, _ sampleRate: Double, _ hostTime: UInt64) -> Void

    private var tapID: AudioObjectID = kAudioObjectUnknown
    private var aggID: AudioObjectID = kAudioObjectUnknown
    private var ioProcID: AudioDeviceIOProcID?
    private var routeListenerBlock: AudioObjectPropertyListenerBlock?
    private var devicesListenerBlock: AudioObjectPropertyListenerBlock?
    private let lock = NSLock()
    private var started = false
    public private(set) var sampleRate: Double = 44100.0
    public private(set) var outputDeviceUID: String = ""
    public private(set) var excludedSelf: Bool = false
    public var onRouteChange: (() -> Void)?

    public init() {}

    deinit {
        stop()
    }

    /// Start tapping system-wide playback. When `excludeSelf` is true, excludes this process's own TTS
    /// so Stage 1 AEC3 handles Entity's AUX speaker cleanly while Stage 2 handles all other apps (MacBook speakers).
    public func start(excludeSelf: Bool = true, onAudio: @escaping Callback) throws {
        lock.lock()
        defer { lock.unlock() }
        guard !started else { return }

        let outUID = AudioDeviceRouter.defaultOutputUID() ?? ""
        self.outputDeviceUID = outUID

        var excluded: [AudioObjectID] = []
        if excludeSelf, let selfObj = AudioDeviceRouter.currentProcessAudioObjectID() {
            excluded = [selfObj]
            self.excludedSelf = true
        } else {
            self.excludedSelf = false
        }

        let desc = CATapDescription(monoGlobalTapButExcludeProcesses: excluded)
        desc.name = excludeSelf ? "EntityOtherAppsAudioAEC" : "EntitySystemAudioAEC"
        desc.isPrivate = true
        desc.muteBehavior = .unmuted

        var tid: AudioObjectID = kAudioObjectUnknown
        var err = AudioHardwareCreateProcessTap(desc, &tid)
        guard err == noErr, tid != kAudioObjectUnknown else {
            throw FaceError("AudioHardwareCreateProcessTap failed (OSStatus \(err))")
        }

        var tapUidRef: Unmanaged<CFString>?
        var tapUidSz = UInt32(MemoryLayout<Unmanaged<CFString>?>.size)
        var tapUidAddr = AudioObjectPropertyAddress(
            mSelector: kAudioTapPropertyUID,
            mScope: kAudioObjectPropertyScopeGlobal,
            mElement: kAudioObjectPropertyElementMain
        )
        _ = AudioObjectGetPropertyData(tid, &tapUidAddr, 0, nil, &tapUidSz, &tapUidRef)
        let tapUID = (tapUidRef?.takeRetainedValue() as String?) ?? desc.uuid.uuidString

        var aggDesc: [String: Any] = [
            kAudioAggregateDeviceNameKey as String: "EntitySystemAudioTap",
            kAudioAggregateDeviceUIDKey as String: "dev.entity.systap.\(UUID().uuidString)",
            kAudioAggregateDeviceIsPrivateKey as String: true,
            kAudioAggregateDeviceIsStackedKey as String: false,
            kAudioAggregateDeviceTapAutoStartKey as String: true,
            kAudioAggregateDeviceTapListKey as String: [[
                kAudioSubTapUIDKey as String: tapUID,
                kAudioSubTapDriftCompensationKey as String: true,
            ]],
        ]
        if !outUID.isEmpty {
            aggDesc[kAudioAggregateDeviceMainSubDeviceKey as String] = outUID
            aggDesc[kAudioAggregateDeviceSubDeviceListKey as String] = [[kAudioSubDeviceUIDKey as String: outUID]]
        }

        var aid: AudioObjectID = kAudioObjectUnknown
        err = AudioHardwareCreateAggregateDevice(aggDesc as CFDictionary, &aid)
        guard err == noErr, aid != kAudioObjectUnknown else {
            AudioHardwareDestroyProcessTap(tid)
            throw FaceError("AudioHardwareCreateAggregateDevice failed (OSStatus \(err))")
        }

        var sr: Float64 = 44100.0
        var srSz = UInt32(MemoryLayout<Float64>.size)
        var srAddr = AudioObjectPropertyAddress(
            mSelector: kAudioDevicePropertyNominalSampleRate,
            mScope: kAudioObjectPropertyScopeGlobal,
            mElement: kAudioObjectPropertyElementMain
        )
        if AudioObjectGetPropertyData(aid, &srAddr, 0, nil, &srSz, &sr) == noErr, sr > 8000 {
            self.sampleRate = sr
        }
        let tapSR = self.sampleRate

        var procID: AudioDeviceIOProcID?
        err = AudioDeviceCreateIOProcIDWithBlock(&procID, aid, nil) { inNow, inInputData, inInputTime, _, _ in
            let abl = UnsafeMutableAudioBufferListPointer(UnsafeMutablePointer(mutating: inInputData))
            guard let buf = abl.first, let raw = buf.mData, buf.mDataByteSize > 0 else { return }
            let ch = max(1, Int(buf.mNumberChannels))
            let totalFloats = Int(buf.mDataByteSize) / MemoryLayout<Float>.size
            let frames = totalFloats / ch
            guard frames > 0 else { return }
            let fp = raw.assumingMemoryBound(to: Float.self)
            let ht = inInputTime.pointee.mHostTime != 0 ? inInputTime.pointee.mHostTime : inNow.pointee.mHostTime
            if ch == 1 {
                onAudio(fp, frames, tapSR, ht)
            } else {
                var mono = [Float](repeating: 0, count: frames)
                let inv = 1.0 / Float(ch)
                for i in 0..<frames {
                    var s: Float = 0
                    for c in 0..<ch { s += fp[i * ch + c] }
                    mono[i] = s * inv
                }
                mono.withUnsafeBufferPointer { mp in
                    onAudio(mp.baseAddress!, frames, tapSR, ht)
                }
            }
        }
        guard err == noErr, let validProc = procID else {
            AudioHardwareDestroyAggregateDevice(aid)
            AudioHardwareDestroyProcessTap(tid)
            throw FaceError("AudioDeviceCreateIOProcIDWithBlock failed (OSStatus \(err))")
        }

        err = AudioDeviceStart(aid, validProc)
        guard err == noErr else {
            AudioDeviceDestroyIOProcID(aid, validProc)
            AudioHardwareDestroyAggregateDevice(aid)
            AudioHardwareDestroyProcessTap(tid)
            throw FaceError("AudioDeviceStart failed (OSStatus \(err))")
        }

        self.tapID = tid
        self.aggID = aid
        self.ioProcID = validProc
        self.started = true

        // Watch for default output route switches or device plug/unplug (AUX/AirPods) so supervisor rebinds cleanly.
        var routeAddr = AudioObjectPropertyAddress(
            mSelector: kAudioHardwarePropertyDefaultOutputDevice,
            mScope: kAudioObjectPropertyScopeGlobal,
            mElement: kAudioObjectPropertyElementMain
        )
        let listener: AudioObjectPropertyListenerBlock = { [weak self] _, _ in
            guard let self else { return }
            let cur = AudioDeviceRouter.defaultOutputUID() ?? ""
            if !cur.isEmpty && cur != self.outputDeviceUID {
                self.onRouteChange?()
            }
        }
        self.routeListenerBlock = listener
        AudioObjectAddPropertyListenerBlock(
            AudioObjectID(kAudioObjectSystemObject),
            &routeAddr,
            DispatchQueue.global(qos: .utility),
            listener
        )

        var devAddr = AudioObjectPropertyAddress(
            mSelector: kAudioHardwarePropertyDevices,
            mScope: kAudioObjectPropertyScopeGlobal,
            mElement: kAudioObjectPropertyElementMain
        )
        let initialUIDs = Set(AudioDeviceRouter.allOutputDevices().map(\.uid))
        let devListener: AudioObjectPropertyListenerBlock = { [weak self] _, _ in
            guard let self else { return }
            let nowUIDs = Set(AudioDeviceRouter.allOutputDevices().map(\.uid))
            // Ignore private aggregate taps added/removed by ourselves or other apps; only react to real hardware changes.
            let changed = nowUIDs.symmetricDifference(initialUIDs).filter { !$0.hasPrefix("dev.entity.") && !$0.contains("CADefaultDeviceAggregate") }
            if !changed.isEmpty {
                self.onRouteChange?()
            }
        }
        self.devicesListenerBlock = devListener
        AudioObjectAddPropertyListenerBlock(
            AudioObjectID(kAudioObjectSystemObject),
            &devAddr,
            DispatchQueue.global(qos: .utility),
            devListener
        )
    }

    public func stop() {
        lock.lock()
        defer { lock.unlock() }
        if let listener = routeListenerBlock {
            var routeAddr = AudioObjectPropertyAddress(
                mSelector: kAudioHardwarePropertyDefaultOutputDevice,
                mScope: kAudioObjectPropertyScopeGlobal,
                mElement: kAudioObjectPropertyElementMain
            )
            AudioObjectRemovePropertyListenerBlock(
                AudioObjectID(kAudioObjectSystemObject),
                &routeAddr,
                DispatchQueue.global(qos: .utility),
                listener
            )
            routeListenerBlock = nil
        }
        if let listener = devicesListenerBlock {
            var devAddr = AudioObjectPropertyAddress(
                mSelector: kAudioHardwarePropertyDevices,
                mScope: kAudioObjectPropertyScopeGlobal,
                mElement: kAudioObjectPropertyElementMain
            )
            AudioObjectRemovePropertyListenerBlock(
                AudioObjectID(kAudioObjectSystemObject),
                &devAddr,
                DispatchQueue.global(qos: .utility),
                listener
            )
            devicesListenerBlock = nil
        }
        if let proc = ioProcID, aggID != kAudioObjectUnknown {
            AudioDeviceStop(aggID, proc)
            AudioDeviceDestroyIOProcID(aggID, proc)
            ioProcID = nil
        }
        if aggID != kAudioObjectUnknown {
            AudioHardwareDestroyAggregateDevice(aggID)
            aggID = kAudioObjectUnknown
        }
        if tapID != kAudioObjectUnknown {
            AudioHardwareDestroyProcessTap(tapID)
            tapID = kAudioObjectUnknown
        }
        started = false
    }
}
#endif
