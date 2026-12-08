// SPDX-License-Identifier: GPL-3.0-only
// SPDX-FileCopyrightText: 2026 Joachim Seidl
// Video parts, rect parsing and strict in-order frame assembly (PROTOCOL.md §6), display-free.
// A part's payload is copied once, on the stripe's reader, into a PayloadBuffer the display side
// supplies (a shared-storage MTLBuffer in the app); rects point into it by offset, so the GPU reads
// the bytes where they landed. Validation follows linux/receiver: any violation is fatal for the session.
import Foundation
@preconcurrency import Panelin5KProtocol

/// Memory a part's payload is received into. `backing` keeps the owner (e.g. an MTLBuffer) alive;
/// the buffer goes back to its pool when the last reference (frame, GPU completion) is dropped.
public final class PayloadBuffer: @unchecked Sendable {
    public let bytes: UnsafeMutableRawPointer
    public let capacity: Int
    public let backing: AnyObject?
    private let onRelease: (() -> Void)?
    public init(bytes: UnsafeMutableRawPointer, capacity: Int, backing: AnyObject?, onRelease: (() -> Void)?) {
        self.bytes = bytes; self.capacity = capacity; self.backing = backing; self.onRelease = onRelease
    }
    /// Plain heap memory (tests, the simulated display).
    public static func heap(_ n: Int) -> PayloadBuffer {
        let p = UnsafeMutableRawPointer.allocate(byteCount: max(n, 1), alignment: 64)
        return PayloadBuffer(bytes: p, capacity: max(n, 1), backing: nil, onRelease: { p.deallocate() })
    }
    deinit { onRelease?() }
}

public protocol PayloadAllocator: AnyObject, Sendable {
    func allocate(_ length: Int) -> PayloadBuffer
}

public final class HeapAllocator: PayloadAllocator, @unchecked Sendable {
    public init() {}
    public func allocate(_ length: Int) -> PayloadBuffer { .heap(length) }
}

/// One rect of a part: where it goes on the canvas and where its bytes are in the part's buffer.
public struct PartRect: Equatable, Sendable {
    public var x, y, w, h: Int
    public var format: RectDesc.Format
    public var offset: Int
    public var length: Int
}

public struct ReceivedPart: @unchecked Sendable {
    public var header: FrameHeader
    public var rects: [PartRect]
    public var buffer: PayloadBuffer
    public var rxNs: UInt64
    public var stripe: Int
}

/// A complete frame, ready for the canvas: every rect of every part, in part order.
public struct AssembledFrame: @unchecked Sendable {
    public var seq: UInt64
    public var flags: FrameHeader.Flags
    public var captureTsNs: UInt64
    public var rxNs: UInt64
    public var bytes: Int
    /// (buffer, rects in that buffer), one entry per part.
    public var parts: [(PayloadBuffer, [PartRect])]
    public var rectCount: Int { parts.reduce(0) { $0 + $1.1.count } }
}

public enum FrameError: Error, Equatable, CustomStringConvertible {
    case malformed(String)
    public var description: String { if case .malformed(let s) = self { return s }; return "malformed" }
}

public enum PartParser {
    /// Parses a RECTS payload in place (PROTOCOL.md §6.2, §6.3): bounds, NV12 alignment, data_len, no trailing bytes.
    public static func rects(in buf: PayloadBuffer, length: Int, count: Int, canvasW: Int, canvasH: Int) throws -> [PartRect] {
        var out: [PartRect] = []
        out.reserveCapacity(count)
        var pos = 0
        let p = UnsafeRawBufferPointer(start: buf.bytes, count: length)
        func u16(_ o: Int) -> Int { Int(p.loadUnaligned(fromByteOffset: o, as: UInt16.self).littleEndian) }
        func u32(_ o: Int) -> Int { Int(p.loadUnaligned(fromByteOffset: o, as: UInt32.self).littleEndian) }
        for _ in 0..<count {
            guard pos + RectDesc.size <= length else { throw FrameError.malformed("rect descriptor past payload end") }
            let x = u16(pos), y = u16(pos + 2), w = u16(pos + 4), h = u16(pos + 6)
            guard let f = RectDesc.Format(rawValue: p[pos + 8]) else { throw FrameError.malformed("rect format \(p[pos + 8])") }
            let dataLen = u32(pos + 12)
            pos += RectDesc.size
            guard w > 0, h > 0, x + w <= canvasW, y + h <= canvasH else { throw FrameError.malformed("rect \(x),\(y) \(w)x\(h) out of bounds") }
            guard f != .p010 else { throw FrameError.malformed("p010 not supported") }
            if f == .nv12, x % 2 != 0 || y % 2 != 0 || w % 2 != 0 || h % 2 != 0 { throw FrameError.malformed("odd NV12 rect") }
            guard dataLen == Int(RectDesc.expectedLen(w: UInt16(w), h: UInt16(h), format: f)) else { throw FrameError.malformed("data_len") }
            guard pos + dataLen <= length else { throw FrameError.malformed("rect data past payload end") }
            out.append(PartRect(x: x, y: y, w: w, h: h, format: f, offset: pos, length: dataLen))
            pos += dataLen
        }
        guard pos == length else { throw FrameError.malformed("trailing bytes") }
        return out
    }
}

/// Reassembles parts per seq and releases frames strictly in order.
public struct FrameAssembler {
    public let canvasW: Int, canvasH: Int, stripes: Int, maxInflight: Int
    public private(set) var nextApply: UInt64 = 1
    /// Largest number of frames seen ahead of the last applied one.
    public private(set) var maxAhead = 0
    private struct Partial { var count: Int; var parts: [Int: ReceivedPart]; var lastRx: UInt64 }
    private var partial: [UInt64: Partial] = [:]

    public init(canvasW: Int, canvasH: Int, stripes: Int, maxInflight: Int) {
        self.canvasW = canvasW; self.canvasH = canvasH; self.stripes = max(1, stripes); self.maxInflight = maxInflight
    }

    public var pendingFrames: Int { partial.count }

    /// Adds a part; returns the frames that became complete, in order. Throws on any violation.
    public mutating func add(_ part: ReceivedPart) throws -> [AssembledFrame] {
        let h = part.header
        guard h.kind == .rects else { throw FrameError.malformed("HEVC frames are not supported (caps nv12,bgra)") }
        guard Int(h.canvasW) == canvasW, Int(h.canvasH) == canvasH else { throw FrameError.malformed("canvas \(h.canvasW)x\(h.canvasH) != \(canvasW)x\(canvasH)") }
        guard h.seq >= nextApply else { throw FrameError.malformed("seq \(h.seq) repeated (next \(nextApply))") }
        guard Int(h.partIndex) % stripes == part.stripe else { throw FrameError.malformed("part \(h.partIndex) on stripe \(part.stripe)") }
        if partial[h.seq] == nil {
            // Not enforced (like linux/receiver): frame_applied acks are still on the wire. Kept as a statistic.
            maxAhead = max(maxAhead, Int(h.seq - (nextApply - 1)))
        }
        var p = partial[h.seq] ?? Partial(count: Int(h.partCount), parts: [:], lastRx: part.rxNs)
        guard p.count == Int(h.partCount) else { throw FrameError.malformed("part_count changed within frame \(h.seq)") }
        guard p.parts[Int(h.partIndex)] == nil else { throw FrameError.malformed("duplicate part \(h.partIndex) of \(h.seq)") }
        p.parts[Int(h.partIndex)] = part
        p.lastRx = max(p.lastRx, part.rxNs)
        partial[h.seq] = p

        var done: [AssembledFrame] = []
        while let f = partial[nextApply], f.parts.count == f.count {
            partial.removeValue(forKey: nextApply)
            done.append(try finish(nextApply, f))
            nextApply += 1
        }
        return done
    }

    private func finish(_ seq: UInt64, _ f: Partial) throws -> AssembledFrame {
        let ordered = (0..<f.count).map { f.parts[$0]! }
        let first = ordered[0].header
        guard ordered.allSatisfy({ $0.header.flags == first.flags }) else { throw FrameError.malformed("parts of frame \(seq) disagree on flags") }
        if seq == 1, !first.flags.contains(.full) { throw FrameError.malformed("first frame is not FULL") }
        var area = 0, bytes = 0
        for p in ordered { bytes += Int(p.header.payloadLen) + FrameHeader.size; for r in p.rects { area += r.w * r.h } }
        if first.flags.contains(.full), area != canvasW * canvasH { throw FrameError.malformed("FULL frame \(seq) covers \(area) px, not the canvas") }
        if !first.flags.contains(.full) || ordered.count > 1 { try checkOverlap(seq, ordered) }
        return AssembledFrame(seq: seq, flags: first.flags, captureTsNs: first.captureTsNs, rxNs: f.lastRx, bytes: bytes,
                              parts: ordered.map { ($0.buffer, $0.rects) })
    }

    /// Rects of one frame must not overlap (PROTOCOL.md §6.2). Sorted sweep, so large rect counts stay cheap.
    private func checkOverlap(_ seq: UInt64, _ parts: [ReceivedPart]) throws {
        let all = parts.flatMap(\.rects).sorted { $0.y < $1.y }
        var active: [PartRect] = []
        for r in all {
            active.removeAll { $0.y + $0.h <= r.y }
            for o in active where r.x < o.x + o.w && o.x < r.x + r.w && r.y < o.y + o.h {
                throw FrameError.malformed("overlapping rects in frame \(seq)")
            }
            active.append(r)
        }
    }
}

/// The display side of a session (the Metal canvas in the app, `SimSink` in tests).
public protocol FrameSink: AnyObject {
    /// Canvas size for `hello_ack.display`.
    var display: DisplayInfo { get }
    var allocator: PayloadAllocator { get }
    /// A session starts or ends: clear to black, reset presentation state.
    func sessionStarted()
    func sessionEnded()
    /// Applies a frame in order. Returns once the canvas update is queued; must not block on the GPU.
    func apply(_ frame: AssembledFrame)
    /// Called by the sink when a frame reached the glass (present_ns in CLOCK_UPTIME_RAW ns), or was dropped unseen.
    var onPresented: ((_ seq: UInt64, _ presentNs: UInt64) -> Void)? { get set }
    var onDiscarded: ((_ seq: UInt64) -> Void)? { get set }
    /// Display refresh: period and the last vblank (CLOCK_UPTIME_RAW ns).
    var onVBlank: ((_ periodNs: UInt64, _ lastNs: UInt64) -> Void)? { get set }
    /// One short text about the render side since the last call (GPU time, presents), for the stats log line.
    func takeRenderStats() -> String
}

public extension FrameSink {
    func takeRenderStats() -> String { "" }
}
