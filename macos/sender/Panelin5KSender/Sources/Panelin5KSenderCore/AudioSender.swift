// SPDX-License-Identifier: GPL-3.0-only
// SPDX-FileCopyrightText: 2026 Joachim Seidl
// Audio channel (PROTOCOL.md §7): system audio from ScreenCaptureKit → s16le stereo 48 kHz,
// 240-frame (5 ms) packets with the capture timestamp of their first sample (sender clock).
import AVFoundation
import CoreMedia
import Foundation
import Panelin5KProtocol

public final class AudioSender {
    let conn: PLConnection
    let q = DispatchQueue(label: "panelin5k.audio", qos: .userInteractive)
    var seq: UInt32 = 0
    var pending: [Int16] = []          // interleaved L,R
    var pendingStartNs: UInt64 = 0
    public private(set) var packets = 0
    static let framesPerPacket = 240

    init(conn: PLConnection) { self.conn = conn }

    func submit(_ sb: CMSampleBuffer) {
        guard let fmt = CMSampleBufferGetFormatDescription(sb),
              let asbd = CMAudioFormatDescriptionGetStreamBasicDescription(fmt)?.pointee,
              asbd.mFormatID == kAudioFormatLinearPCM else { return }
        let frames = CMSampleBufferGetNumSamples(sb)
        guard frames > 0 else { return }
        let ptsNs = UInt64(max(0, CMSampleBufferGetPresentationTimeStamp(sb).seconds * 1e9))   // host clock = mach time
        let isFloat = asbd.mFormatFlags & kAudioFormatFlagIsFloat != 0
        let nonInterleaved = asbd.mFormatFlags & kAudioFormatFlagIsNonInterleaved != 0
        let ch = Int(asbd.mChannelsPerFrame)
        guard isFloat, asbd.mBitsPerChannel == 32, ch >= 1 else { return }   // ScreenCaptureKit delivers float32

        var abl = AudioBufferList()
        var block: CMBlockBuffer?
        let size = MemoryLayout<AudioBufferList>.size + MemoryLayout<AudioBuffer>.size * max(0, ch - 1)
        let listPtr = UnsafeMutableRawPointer.allocate(byteCount: size, alignment: 16)
        defer { listPtr.deallocate() }
        let list = listPtr.bindMemory(to: AudioBufferList.self, capacity: 1)
        _ = abl
        guard CMSampleBufferGetAudioBufferListWithRetainedBlockBuffer(sb, bufferListSizeNeededOut: nil, bufferListOut: list, bufferListSize: size,
                                                                      blockBufferAllocator: nil, blockBufferMemoryAllocator: nil,
                                                                      flags: kCMSampleBufferFlag_AudioBufferList_Assure16ByteAlignment,
                                                                      blockBufferOut: &block) == noErr else { return }
        let bufs = UnsafeMutableAudioBufferListPointer(list)
        var out = [Int16](repeating: 0, count: frames * 2)
        func s16(_ f: Float) -> Int16 { Int16(max(-32768, min(32767, (f * 32767).rounded()))) }
        if nonInterleaved {
            let l = bufs[0].mData!.assumingMemoryBound(to: Float.self)
            let r = (bufs.count > 1 ? bufs[1].mData! : bufs[0].mData!).assumingMemoryBound(to: Float.self)
            for i in 0..<frames { out[2 * i] = s16(l[i]); out[2 * i + 1] = s16(r[i]) }
        } else {
            let p = bufs[0].mData!.assumingMemoryBound(to: Float.self)
            for i in 0..<frames { out[2 * i] = s16(p[i * ch]); out[2 * i + 1] = s16(p[i * ch + (ch > 1 ? 1 : 0)]) }
        }
        q.async { [self] in
            if pending.isEmpty { pendingStartNs = ptsNs }
            pending.append(contentsOf: out)
            flush()
        }
    }

    private func flush() {
        let n = Self.framesPerPacket
        while pending.count >= n * 2 {
            let chunk = pending.prefix(n * 2)
            let payload = chunk.withUnsafeBytes { Data($0) }
            let h = AudioHeader(format: .s16le, channels: 2, sampleRate: 48000, seq: seq, frames: UInt32(n),
                                captureTsNs: pendingStartNs, payloadLen: UInt32(payload.count))
            conn.send(h.encode() + payload)
            seq &+= 1
            packets += 1
            pending.removeFirst(n * 2)
            pendingStartNs += UInt64(n) * 1_000_000_000 / 48000
        }
    }

    func close() { conn.cancel() }
}
