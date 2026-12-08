// SPDX-License-Identifier: GPL-3.0-only
// SPDX-FileCopyrightText: 2026 Joachim Seidl
// ScreenCaptureKit capture of the virtual display.
// minimumFrameInterval 1/120 (1/60 drops frames); the sender paces itself.
import CoreMedia
import CoreVideo
import Foundation
import Panelin5KProtocol
import ScreenCaptureKit

public struct CapturedFrame {
    public let pixelBuffer: CVPixelBuffer
    /// Dirty rects in pixels.
    public let dirty: [(x: Int, y: Int, w: Int, h: Int)]
    /// Sender clock (ns) when the frame was delivered.
    public let captureNs: UInt64
}

public final class ScreenCapture: NSObject, SCStreamOutput, SCStreamDelegate {
    private var stream: SCStream?
    private let queue = DispatchQueue(label: "panelin5k.capture", qos: .userInteractive)
    private let onFrame: (CapturedFrame) -> Void
    public var onStop: ((Error) -> Void)?
    /// System audio (48 kHz stereo) when `captureAudio` is set before `start`.
    public var onAudio: ((CMSampleBuffer) -> Void)?
    public var captureAudio = false
    private let audioQueue = DispatchQueue(label: "panelin5k.audio-capture", qos: .userInteractive)

    public init(onFrame: @escaping (CapturedFrame) -> Void) { self.onFrame = onFrame }

    public func start(displayID: CGDirectDisplayID, width: Int, height: Int, showsCursor: Bool = true) async throws {
        var display: SCDisplay?
        for _ in 0..<40 {   // the virtual display can take a moment to show up in SCShareableContent
            let content = try await SCShareableContent.excludingDesktopWindows(false, onScreenWindowsOnly: false)
            display = content.displays.first { $0.displayID == displayID }
            if display != nil { break }
            try await Task.sleep(nanoseconds: 100_000_000)
        }
        guard let display else { throw VirtualDisplay.Failure(description: "virtual display not visible to ScreenCaptureKit") }
        let cfg = SCStreamConfiguration()
        cfg.width = width
        cfg.height = height
        cfg.pixelFormat = kCVPixelFormatType_32BGRA
        cfg.minimumFrameInterval = CMTime(value: 1, timescale: 120)
        cfg.queueDepth = 4
        cfg.showsCursor = showsCursor
        cfg.colorSpaceName = CGColorSpace.displayP3
        if captureAudio {
            cfg.capturesAudio = true
            cfg.sampleRate = 48000
            cfg.channelCount = 2
            cfg.excludesCurrentProcessAudio = true
        }
        let s = SCStream(filter: SCContentFilter(display: display, excludingWindows: []), configuration: cfg, delegate: self)
        try s.addStreamOutput(self, type: .screen, sampleHandlerQueue: queue)
        if captureAudio { try s.addStreamOutput(self, type: .audio, sampleHandlerQueue: audioQueue) }
        try await s.startCapture()
        stream = s
    }

    public func stop() async {
        try? await stream?.stopCapture()
        stream = nil
    }

    public func stream(_ stream: SCStream, didOutputSampleBuffer sb: CMSampleBuffer, of type: SCStreamOutputType) {
        if type == .audio { if sb.isValid { onAudio?(sb) }; return }
        guard type == .screen else { return }
        let now = PLClock.now()
        guard let arr = CMSampleBufferGetSampleAttachmentsArray(sb, createIfNecessary: false) as? [[SCStreamFrameInfo: Any]],
              let info = arr.first, let raw = info[.status] as? Int, SCFrameStatus(rawValue: raw) == .complete,
              let pb = CMSampleBufferGetImageBuffer(sb) else { return }
        let rects = ((info[.dirtyRects] as? [NSDictionary]) ?? []).compactMap { CGRect(dictionaryRepresentation: $0 as CFDictionary) }
        let dirty = rects.map { r in
            (x: Int(r.minX.rounded(.down)), y: Int(r.minY.rounded(.down)),
             w: Int(r.width.rounded(.up)) + 1, h: Int(r.height.rounded(.up)) + 1)
        }
        onFrame(CapturedFrame(pixelBuffer: pb, dirty: dirty, captureNs: now))
    }

    public func stream(_ stream: SCStream, didStopWithError error: Error) { onStop?(error) }
}
