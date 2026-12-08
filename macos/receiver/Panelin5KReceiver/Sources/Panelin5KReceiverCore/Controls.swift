// SPDX-License-Identifier: GPL-3.0-only
// SPDX-FileCopyrightText: 2026 Joachim Seidl
// Brightness and volume of the receiving Mac (counterpart of linux/receiver/src/controls.rs).
// - Volume: the default output device's main volume and mute (what the volume keys change), CoreAudio.
// - Brightness: built-in panels (iMac, MacBook) through DisplayServices, loaded at run time; external
//   displays report nil, so the sender keeps its slider hidden (PROTOCOL.md: levels are only reported if applicable).
// - Coalescing: setters only replace a pending value; a worker applies the newest at most every 50 ms.
// Changes made on this Mac are picked up by the server polling `brightness`/`volume` (dead-band, hold-off there).
import AudioToolbox
import CoreAudio
import CoreGraphics
import Foundation

public final class MacControls: ReceiverControls, @unchecked Sendable {
    /// The display whose brightness is controlled (the one the receiver window is on).
    public var displayID: CGDirectDisplayID
    public var onChange: (() -> Void)?
    private let worker = DispatchQueue(label: "panelin5k.controls")
    private var pendingB: Double?, pendingV: (Double, Bool)?
    private var scheduled = false
    private let lock = NSLock()

    public init(displayID: CGDirectDisplayID) { self.displayID = displayID }

    // MARK: brightness (DisplayServices)

    private typealias GetFn = @convention(c) (CGDirectDisplayID, UnsafeMutablePointer<Float>) -> Int32
    private typealias SetFn = @convention(c) (CGDirectDisplayID, Float) -> Int32
    private static let ds: (get: GetFn, set: SetFn)? = {
        guard let h = dlopen("/System/Library/PrivateFrameworks/DisplayServices.framework/DisplayServices", RTLD_LAZY),
              let g = dlsym(h, "DisplayServicesGetBrightness"), let s = dlsym(h, "DisplayServicesSetBrightness") else { return nil }
        return (unsafeBitCast(g, to: GetFn.self), unsafeBitCast(s, to: SetFn.self))
    }()

    public var brightness: Double? {
        guard CGDisplayIsBuiltin(displayID) != 0, let ds = Self.ds else { return nil }
        var v: Float = 0
        return ds.get(displayID, &v) == 0 ? Double(v) : nil
    }

    public func setBrightness(_ v: Double) {
        lock.lock(); pendingB = v; lock.unlock(); schedule()
    }

    // MARK: volume (CoreAudio, default output)

    private static func defaultOutput() -> AudioObjectID? {
        var id = AudioObjectID(0), size = UInt32(MemoryLayout<AudioObjectID>.size)
        var a = AudioObjectPropertyAddress(mSelector: kAudioHardwarePropertyDefaultOutputDevice,
                                           mScope: kAudioObjectPropertyScopeGlobal, mElement: kAudioObjectPropertyElementMain)
        return AudioObjectGetPropertyData(AudioObjectID(kAudioObjectSystemObject), &a, 0, nil, &size, &id) == noErr && id != 0 ? id : nil
    }
    private static var volAddr = AudioObjectPropertyAddress(mSelector: kAudioHardwareServiceDeviceProperty_VirtualMainVolume,
                                                            mScope: kAudioDevicePropertyScopeOutput, mElement: kAudioObjectPropertyElementMain)
    private static var muteAddr = AudioObjectPropertyAddress(mSelector: kAudioDevicePropertyMute,
                                                             mScope: kAudioDevicePropertyScopeOutput, mElement: kAudioObjectPropertyElementMain)

    public var volume: (value: Double, muted: Bool)? {
        guard let dev = Self.defaultOutput(), AudioObjectHasProperty(dev, &Self.volAddr) else { return nil }
        var v = Float32(0), size = UInt32(MemoryLayout<Float32>.size)
        guard AudioObjectGetPropertyData(dev, &Self.volAddr, 0, nil, &size, &v) == noErr else { return nil }
        var m = UInt32(0); size = UInt32(MemoryLayout<UInt32>.size)
        let muted = AudioObjectHasProperty(dev, &Self.muteAddr) && AudioObjectGetPropertyData(dev, &Self.muteAddr, 0, nil, &size, &m) == noErr && m != 0
        return (Double(v), muted)
    }

    public func setVolume(_ v: Double, muted: Bool) {
        lock.lock(); pendingV = (v, muted); lock.unlock(); schedule()
    }

    // MARK: coalescing worker

    private func schedule() {
        lock.lock(); defer { lock.unlock() }
        guard !scheduled else { return }
        scheduled = true
        worker.async { [weak self] in self?.drain() }
    }

    private func drain() {
        lock.lock(); let b = pendingB, v = pendingV; pendingB = nil; pendingV = nil; lock.unlock()
        if let b, CGDisplayIsBuiltin(displayID) != 0, let ds = Self.ds { _ = ds.set(displayID, Float(max(0.0, min(1.0, b)))) }
        if let (val, muted) = v, let dev = Self.defaultOutput() {
            var f = Float32(max(0.0, min(1.0, val)))
            AudioObjectSetPropertyData(dev, &Self.volAddr, 0, nil, UInt32(MemoryLayout<Float32>.size), &f)
            if AudioObjectHasProperty(dev, &Self.muteAddr) {
                var m: UInt32 = muted ? 1 : 0
                AudioObjectSetPropertyData(dev, &Self.muteAddr, 0, nil, UInt32(MemoryLayout<UInt32>.size), &m)
            }
        }
        worker.asyncAfter(deadline: .now() + 0.05) { [weak self] in
            guard let self else { return }
            self.lock.lock()
            let more = self.pendingB != nil || self.pendingV != nil
            if !more { self.scheduled = false }
            self.lock.unlock()
            if more { self.drain() }
        }
    }
}
