// SPDX-License-Identifier: GPL-3.0-only
// SPDX-FileCopyrightText: 2026 Joachim Seidl
// File exchange wire format (PROTOCOL.md §5.7): records on the files connection, and its JSON messages.
import Foundation

public enum FilesWire {
    /// Largest data chunk in one record.
    public static let maxData = 4 << 20
    public static let dataHeaderLen = 16
    /// Largest record payload (kind byte + data header + data).
    public static let maxRecordLen = 1 + dataHeaderLen + maxData
    /// Unacked data a sender may have in flight.
    public static let window: UInt64 = 8 << 20
    /// The receiving side acks at least this often.
    public static let ackEvery: UInt64 = 4 << 20
    /// No bytes and no records for this long while a file is open closes the connection.
    public static let stall: TimeInterval = 30

    /// `valid_path` of the reference engine: relative, `/`-separated, no `.`/`..`/empty parts, no controls.
    public static func validPath(_ p: String) -> Bool {
        if p.isEmpty || p.utf8.count > 1024 || p.hasPrefix("/") || p.contains("\\") { return false }
        if p.unicodeScalars.contains(where: { $0.value < 0x20 || $0.value == 0x7f || ($0.value >= 0x80 && $0.value < 0xa0) }) { return false }
        return p.split(separator: "/", omittingEmptySubsequences: false).allSatisfy { !$0.isEmpty && $0 != "." && $0 != ".." }
    }

    /// `.<name>.panelin5k-partial` next to the target.
    public static func partialName(_ target: URL) -> URL {
        target.deletingLastPathComponent().appendingPathComponent("." + target.lastPathComponent + ".panelin5k-partial")
    }
}

public struct FileDataHeader: Equatable {
    public var fileID: UInt32
    public var offset: UInt64
    public var dataLen: UInt32
    public init(fileID: UInt32, offset: UInt64, dataLen: UInt32) { self.fileID = fileID; self.offset = offset; self.dataLen = dataLen }
}

public enum FilesRecord: Equatable {
    case json(Data)
    case data(FileDataHeader, Data)

    /// `[u32 LE len][kind][payload]`.
    public func encode() throws -> Data {
        var w = LEWriter()
        switch self {
        case .json(let j):
            guard j.count <= PL.controlMaxLen else { throw WireError.tooLarge }
            w.u32(UInt32(1 + j.count)); w.u8(0); w.bytes(j)
        case .data(let h, let d):
            guard !d.isEmpty, d.count <= FilesWire.maxData, d.count == Int(h.dataLen) else { throw WireError.malformed("file data_len") }
            w.u32(UInt32(1 + FilesWire.dataHeaderLen + d.count)); w.u8(1)
            w.u32(h.fileID); w.u64(h.offset); w.u32(h.dataLen); w.bytes(d)
        }
        return w.data
    }

    /// Splits one record off the front of `buffer`; nil if incomplete.
    public static func split(_ buffer: inout Data) throws -> FilesRecord? {
        guard buffer.count >= 4 else { return nil }
        var r = LEReader(buffer)
        let len = Int(try r.int(UInt32.self))
        guard len >= 1, len <= FilesWire.maxRecordLen else { throw WireError.tooLarge }
        guard buffer.count >= 4 + len else { return nil }
        let kind = try r.int(UInt8.self)
        let rec: FilesRecord
        switch kind {
        case 0:
            guard len - 1 <= PL.controlMaxLen else { throw WireError.tooLarge }
            rec = .json(Data(try r.take(len - 1)))
        case 1:
            guard len > 1 + FilesWire.dataHeaderLen else { throw WireError.short }
            let h = FileDataHeader(fileID: try r.int(UInt32.self), offset: try r.int(UInt64.self), dataLen: try r.int(UInt32.self))
            guard h.dataLen > 0, Int(h.dataLen) <= FilesWire.maxData, Int(h.dataLen) == len - 1 - FilesWire.dataHeaderLen else {
                throw WireError.malformed("file data_len")
            }
            rec = .data(h, Data(try r.take(Int(h.dataLen))))
        default: throw WireError.malformed("file record kind")
        }
        buffer = Data(buffer[(buffer.startIndex + 4 + len)...])
        return rec
    }
}

/// The JSON messages of a files connection. Unknown `t` decodes to `.unknown` (ignored, §4.1).
public enum FileMsg: Equatable {
    case offer(id: UInt32, path: String, size: UInt64, mtimeNs: UInt64, baseMtimeNs: UInt64?)
    case accept(id: UInt32, offset: UInt64)
    case skip(id: UInt32)
    case done(id: UInt32)
    case ok(id: UInt32)
    case ack(id: UInt32, offset: UInt64)
    case error(id: UInt32?, code: String, msg: String)
    case unknown

    struct Raw: Codable {
        var t: String
        var id: UInt32?
        var path: String?
        var size: UInt64?
        var mtime_ns: UInt64?
        var base_mtime_ns: UInt64?
        var offset: UInt64?
        var code: String?
        var msg: String?
    }

    public func json() throws -> Data {
        var r: Raw
        switch self {
        case .offer(let id, let path, let size, let m, let b): r = Raw(t: "file_offer", id: id, path: path, size: size, mtime_ns: m, base_mtime_ns: b)
        case .accept(let id, let o): r = Raw(t: "file_accept", id: id, offset: o)
        case .skip(let id): r = Raw(t: "file_skip", id: id)
        case .done(let id): r = Raw(t: "file_done", id: id)
        case .ok(let id): r = Raw(t: "file_ok", id: id)
        case .ack(let id, let o): r = Raw(t: "file_ack", id: id, offset: o)
        case .error(let id, let code, let msg): r = Raw(t: "file_error", id: id, code: code, msg: msg)
        case .unknown: throw WireError.malformed("unknown file message")
        }
        let enc = JSONEncoder()
        enc.outputFormatting = [.withoutEscapingSlashes]
        return try enc.encode(r)
    }

    public func record() throws -> Data { try FilesRecord.json(try json()).encode() }

    public static func parse(_ j: Data) throws -> FileMsg {
        let r = try JSONDecoder().decode(Raw.self, from: j)
        func need<T>(_ v: T?) throws -> T { guard let v else { throw WireError.malformed("\(r.t): missing field") }; return v }
        switch r.t {
        case "file_offer": return .offer(id: try need(r.id), path: try need(r.path), size: try need(r.size), mtimeNs: try need(r.mtime_ns), baseMtimeNs: r.base_mtime_ns)
        case "file_accept": return .accept(id: try need(r.id), offset: try need(r.offset))
        case "file_skip": return .skip(id: try need(r.id))
        case "file_done": return .done(id: try need(r.id))
        case "file_ok": return .ok(id: try need(r.id))
        case "file_ack": return .ack(id: try need(r.id), offset: try need(r.offset))
        case "file_error": return .error(id: r.id, code: r.code ?? "io", msg: r.msg ?? "")
        default: return .unknown
        }
    }
}
