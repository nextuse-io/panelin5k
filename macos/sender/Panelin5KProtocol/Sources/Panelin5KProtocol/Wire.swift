// SPDX-License-Identifier: GPL-3.0-only
// SPDX-FileCopyrightText: 2026 Joachim Seidl
// Panelin5K wire protocol v1 — binary structures (PROTOCOL.md §3.1, §6, §7).
// All integers little-endian.
import Foundation

public enum PL {
    public static let protoVersion: UInt8 = 1
    public static let portControl: UInt16 = 47800
    public static let portVideo: UInt16 = 47801
    public static let portAudio: UInt16 = 47802
    public static let portFiles: UInt16 = 47803
    public static let mdnsService = "_panelin5k._tcp"
    /// Pre-rename service type, still browsed for one release.
    public static let mdnsServiceLegacy = "_omarclink._tcp"
    public static let controlMaxLen = 1 << 20
    public static let partMaxPayload = 64 << 20
}

public enum WireError: Error, Equatable {
    case short, badMagic, badVersion, tooLarge, malformed(String)
}

// MARK: - little-endian helpers

struct LEWriter {
    var data = Data()
    mutating func u8(_ v: UInt8) { data.append(v) }
    mutating func u16(_ v: UInt16) { withUnsafeBytes(of: v.littleEndian) { data.append(contentsOf: $0) } }
    mutating func u32(_ v: UInt32) { withUnsafeBytes(of: v.littleEndian) { data.append(contentsOf: $0) } }
    mutating func u64(_ v: UInt64) { withUnsafeBytes(of: v.littleEndian) { data.append(contentsOf: $0) } }
    mutating func bytes<D: DataProtocol>(_ b: D) { data.append(contentsOf: b) }
    mutating func zeros(_ n: Int) { data.append(contentsOf: repeatElement(0, count: n)) }
}

struct LEReader {
    let data: Data
    var pos: Int
    init(_ d: Data) { data = d; pos = d.startIndex }
    mutating func take(_ n: Int) throws -> Data {
        guard pos + n <= data.endIndex else { throw WireError.short }
        defer { pos += n }
        return data[pos..<pos + n]
    }
    mutating func int<T: FixedWidthInteger>(_: T.Type) throws -> T {
        let d = try take(MemoryLayout<T>.size)
        var v: T = 0
        for (i, b) in d.enumerated() { v |= T(b) << (8 * i) }
        return v
    }
    mutating func skip(_ n: Int) throws { _ = try take(n) }
}

// MARK: - channel hello (64 B)

public struct ChannelHello: Equatable {
    public static let size = 64
    public static let magic = Data("PLCHAN01".utf8)
    public enum Channel: UInt8 { case video = 1, audio = 2, mic = 3, camera = 4, files = 5 }

    public var channel: Channel
    public var stripeIndex: UInt8
    public var stripeCount: UInt8
    public var sessionID: UUID
    public var token: Data // 32 B

    public init(channel: Channel, stripeIndex: UInt8, stripeCount: UInt8, sessionID: UUID, token: Data) {
        self.channel = channel; self.stripeIndex = stripeIndex; self.stripeCount = stripeCount
        self.sessionID = sessionID; self.token = token
    }

    public func encode() -> Data {
        precondition(token.count == 32)
        var w = LEWriter()
        w.bytes(Self.magic); w.u8(channel.rawValue); w.u8(stripeIndex); w.u8(stripeCount); w.zeros(5)
        w.bytes(sessionID.rawBytes); w.bytes(token)
        return w.data
    }

    public static func decode(_ d: Data) throws -> ChannelHello {
        var r = LEReader(d)
        guard try r.take(8) == magic else { throw WireError.badMagic }
        guard let ch = Channel(rawValue: try r.int(UInt8.self)) else { throw WireError.malformed("channel") }
        let si = try r.int(UInt8.self), sc = try r.int(UInt8.self)
        try r.skip(5)
        let sid = UUID(rawBytes: try r.take(16))
        return ChannelHello(channel: ch, stripeIndex: si, stripeCount: sc, sessionID: sid, token: Data(try r.take(32)))
    }
}

// MARK: - frame part header (64 B)

public struct FrameHeader: Equatable {
    public static let size = 64
    public static let magic = Data("PLFR".utf8)
    public enum Kind: UInt8 { case rects = 1, hevcParams = 2, hevcAU = 3 }
    public struct Flags: OptionSet, Equatable {
        public let rawValue: UInt16
        public init(rawValue: UInt16) { self.rawValue = rawValue }
        public static let full = Flags(rawValue: 1 << 0)
        public static let refine = Flags(rawValue: 1 << 1)
        public static let idr = Flags(rawValue: 1 << 2)
    }

    public var kind: Kind
    public var flags: Flags
    public var seq: UInt64
    public var captureTsNs: UInt64
    public var sendTsNs: UInt64
    public var canvasW: UInt16
    public var canvasH: UInt16
    public var partIndex: UInt16
    public var partCount: UInt16
    public var rectCount: UInt16
    public var payloadLen: UInt32

    public init(kind: Kind, flags: Flags, seq: UInt64, captureTsNs: UInt64, sendTsNs: UInt64,
                canvasW: UInt16, canvasH: UInt16, partIndex: UInt16, partCount: UInt16,
                rectCount: UInt16, payloadLen: UInt32) {
        self.kind = kind; self.flags = flags; self.seq = seq; self.captureTsNs = captureTsNs
        self.sendTsNs = sendTsNs; self.canvasW = canvasW; self.canvasH = canvasH
        self.partIndex = partIndex; self.partCount = partCount; self.rectCount = rectCount
        self.payloadLen = payloadLen
    }

    public func encode() -> Data {
        var w = LEWriter()
        w.bytes(Self.magic); w.u8(PL.protoVersion); w.u8(kind.rawValue); w.u16(flags.rawValue)
        w.u64(seq); w.u64(captureTsNs); w.u64(sendTsNs)
        w.u16(canvasW); w.u16(canvasH); w.u16(partIndex); w.u16(partCount); w.u16(rectCount); w.u16(0)
        w.u32(payloadLen); w.zeros(16)
        return w.data
    }

    public static func decode(_ d: Data) throws -> FrameHeader {
        var r = LEReader(d)
        guard try r.take(4) == magic else { throw WireError.badMagic }
        guard try r.int(UInt8.self) == PL.protoVersion else { throw WireError.badVersion }
        guard let kind = Kind(rawValue: try r.int(UInt8.self)) else { throw WireError.malformed("kind") }
        let flags = Flags(rawValue: try r.int(UInt16.self))
        let seq = try r.int(UInt64.self), cap = try r.int(UInt64.self), send = try r.int(UInt64.self)
        let cw = try r.int(UInt16.self), ch = try r.int(UInt16.self)
        let pi = try r.int(UInt16.self), pc = try r.int(UInt16.self), rc = try r.int(UInt16.self)
        try r.skip(2)
        let plen = try r.int(UInt32.self)
        try r.skip(16)
        guard Int(plen) <= PL.partMaxPayload else { throw WireError.tooLarge }
        guard pc >= 1, pi < pc else { throw WireError.malformed("part") }
        return FrameHeader(kind: kind, flags: flags, seq: seq, captureTsNs: cap, sendTsNs: send,
                           canvasW: cw, canvasH: ch, partIndex: pi, partCount: pc, rectCount: rc, payloadLen: plen)
    }
}

// MARK: - rect descriptor (16 B)

public struct RectDesc: Equatable {
    public static let size = 16
    public enum Format: UInt8 { case nv12 = 1, bgra8 = 2, p010 = 3 }
    public var x, y, w, h: UInt16
    public var format: Format
    public var dataLen: UInt32

    public init(x: UInt16, y: UInt16, w: UInt16, h: UInt16, format: Format, dataLen: UInt32) {
        self.x = x; self.y = y; self.w = w; self.h = h; self.format = format; self.dataLen = dataLen
    }

    /// Expected data length for the format (PROTOCOL.md §6.3).
    public static func expectedLen(w: UInt16, h: UInt16, format: Format) -> UInt32 {
        switch format {
        case .nv12: return UInt32(w) * UInt32(h) * 3 / 2
        case .bgra8: return UInt32(w) * UInt32(h) * 4
        case .p010: return UInt32(w) * UInt32(h) * 3
        }
    }

    public func encode() -> Data {
        var wr = LEWriter()
        wr.u16(x); wr.u16(y); wr.u16(w); wr.u16(h); wr.u8(format.rawValue); wr.zeros(3); wr.u32(dataLen)
        return wr.data
    }

    public static func decode(_ d: Data) throws -> RectDesc {
        var r = LEReader(d)
        let x = try r.int(UInt16.self), y = try r.int(UInt16.self), w = try r.int(UInt16.self), h = try r.int(UInt16.self)
        guard let f = Format(rawValue: try r.int(UInt8.self)) else { throw WireError.malformed("format") }
        try r.skip(3)
        return RectDesc(x: x, y: y, w: w, h: h, format: f, dataLen: try r.int(UInt32.self))
    }
}

/// A decoded RECTS payload entry.
public struct Rect: Equatable {
    public var desc: RectDesc
    public var data: Data
    public init(desc: RectDesc, data: Data) { self.desc = desc; self.data = data }
}

public enum RectsPayload {
    public static func encode(_ rects: [Rect]) -> Data {
        var out = Data()
        for r in rects { out.append(r.desc.encode()); out.append(r.data) }
        return out
    }

    /// Decodes and validates a RECTS payload against the canvas (PROTOCOL.md §6.2, §6.3).
    public static func decode(_ payload: Data, count: Int, canvasW: UInt16, canvasH: UInt16) throws -> [Rect] {
        var r = LEReader(payload)
        var out: [Rect] = []
        out.reserveCapacity(count)
        for _ in 0..<count {
            let d = try RectDesc.decode(try r.take(RectDesc.size))
            guard UInt32(d.x) + UInt32(d.w) <= canvasW, UInt32(d.y) + UInt32(d.h) <= canvasH, d.w > 0, d.h > 0
            else { throw WireError.malformed("rect bounds") }
            if d.format == .nv12 {
                guard d.x % 2 == 0, d.y % 2 == 0, d.w % 2 == 0, d.h % 2 == 0 else { throw WireError.malformed("nv12 odd") }
            }
            guard d.dataLen == RectDesc.expectedLen(w: d.w, h: d.h, format: d.format) else {
                throw WireError.malformed("data_len")
            }
            out.append(Rect(desc: d, data: Data(try r.take(Int(d.dataLen)))))
        }
        guard r.pos == payload.endIndex else { throw WireError.malformed("trailing bytes") }
        return out
    }
}

// MARK: - audio header (32 B)

public struct AudioHeader: Equatable {
    public static let size = 32
    public static let magic = Data("PLAU".utf8)
    public enum Format: UInt8 { case s16le = 1, f32le = 2 }
    public var format: Format
    public var channels: UInt8
    public var sampleRate: UInt32
    public var seq: UInt32
    public var frames: UInt32
    public var captureTsNs: UInt64
    public var payloadLen: UInt32

    public init(format: Format, channels: UInt8, sampleRate: UInt32, seq: UInt32, frames: UInt32,
                captureTsNs: UInt64, payloadLen: UInt32) {
        self.format = format; self.channels = channels; self.sampleRate = sampleRate; self.seq = seq
        self.frames = frames; self.captureTsNs = captureTsNs; self.payloadLen = payloadLen
    }

    public func encode() -> Data {
        var w = LEWriter()
        w.bytes(Self.magic); w.u8(PL.protoVersion); w.u8(format.rawValue); w.u8(channels); w.u8(0)
        w.u32(sampleRate); w.u32(seq); w.u32(frames); w.u64(captureTsNs); w.u32(payloadLen)
        return w.data
    }

    public static func decode(_ d: Data) throws -> AudioHeader {
        var r = LEReader(d)
        guard try r.take(4) == magic else { throw WireError.badMagic }
        guard try r.int(UInt8.self) == PL.protoVersion else { throw WireError.badVersion }
        guard let f = Format(rawValue: try r.int(UInt8.self)) else { throw WireError.malformed("format") }
        let ch = try r.int(UInt8.self)
        try r.skip(1)
        return AudioHeader(format: f, channels: ch, sampleRate: try r.int(UInt32.self), seq: try r.int(UInt32.self),
                           frames: try r.int(UInt32.self), captureTsNs: try r.int(UInt64.self),
                           payloadLen: try r.int(UInt32.self))
    }
}

// MARK: - camera frame header (32 B, PROTOCOL.md §7.1)

public struct CameraHeader: Equatable {
    public static let size = 32
    public static let magic = Data("PLCM".utf8)
    public static let maxPayload: UInt32 = 16 << 20
    public var codec: UInt8 // 1 = MJPEG
    public var width: UInt16
    public var height: UInt16
    public var seq: UInt32
    public var captureTsNs: UInt64
    public var payloadLen: UInt32

    public init(codec: UInt8 = 1, width: UInt16, height: UInt16, seq: UInt32, captureTsNs: UInt64, payloadLen: UInt32) {
        self.codec = codec; self.width = width; self.height = height; self.seq = seq
        self.captureTsNs = captureTsNs; self.payloadLen = payloadLen
    }

    public func encode() -> Data {
        var w = LEWriter()
        w.bytes(Self.magic); w.u8(PL.protoVersion); w.u8(codec); w.zeros(2)
        w.u16(width); w.u16(height); w.u32(seq); w.zeros(4); w.u64(captureTsNs); w.u32(payloadLen)
        return w.data
    }

    public static func decode(_ d: Data) throws -> CameraHeader {
        var r = LEReader(d)
        guard try r.take(4) == magic else { throw WireError.badMagic }
        guard try r.int(UInt8.self) == PL.protoVersion else { throw WireError.badVersion }
        let codec = try r.int(UInt8.self)
        guard codec == 1 else { throw WireError.malformed("codec") }
        try r.skip(2)
        let w = try r.int(UInt16.self), h = try r.int(UInt16.self), seq = try r.int(UInt32.self)
        try r.skip(4)
        let ts = try r.int(UInt64.self), len = try r.int(UInt32.self)
        guard len > 0, len <= maxPayload else { throw WireError.malformed("payload_len") }
        return CameraHeader(codec: codec, width: w, height: h, seq: seq, captureTsNs: ts, payloadLen: len)
    }
}

// MARK: - UUID raw bytes

extension UUID {
    public var rawBytes: Data { withUnsafeBytes(of: uuid) { Data($0) } }
    public init(rawBytes d: Data) {
        precondition(d.count == 16)
        var t: uuid_t = (0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0)
        withUnsafeMutableBytes(of: &t) { $0.copyBytes(from: d) }
        self.init(uuid: t)
    }
}
