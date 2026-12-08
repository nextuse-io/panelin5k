// SPDX-License-Identifier: GPL-3.0-only
// SPDX-FileCopyrightText: 2026 Joachim Seidl
// Receiver identity, paired senders and the log file.
// Paired senders live in ~/Library/Application Support/Panelin5K Receiver/peers.json (mode 0600), like
// linux/receiver's ~/.config/panelin5k/peers.json; names and last-seen times sit next to the key.
import Foundation

public enum ReceiverLog {
    private static let q = DispatchQueue(label: "panelin5k.receiverlog", qos: .utility)
    public static var url = FileManager.default.homeDirectoryForCurrentUser.appendingPathComponent("Library/Logs/Panelin5K/receiver.log")
    nonisolated(unsafe) private static var handle: FileHandle?
    nonisolated(unsafe) public static var echo = true
    private static let fmt: ISO8601DateFormatter = { let f = ISO8601DateFormatter(); f.formatOptions = [.withInternetDateTime, .withFractionalSeconds]; return f }()

    public static func write(_ line: String) {
        let s = "[\(fmt.string(from: Date()))] \(line)\n"
        if echo { FileHandle.standardError.write(s.data(using: .utf8)!) }
        q.async {
            if handle == nil {
                try? FileManager.default.createDirectory(at: url.deletingLastPathComponent(), withIntermediateDirectories: true)
                if !FileManager.default.fileExists(atPath: url.path) { FileManager.default.createFile(atPath: url.path, contents: nil) }
                handle = try? FileHandle(forWritingTo: url)
            }
            if let size = try? FileManager.default.attributesOfItem(atPath: url.path)[.size] as? Int, size > 5 << 20 {
                try? handle?.close(); handle = nil
                let old = url.appendingPathExtension("1")
                try? FileManager.default.removeItem(at: old)
                try? FileManager.default.moveItem(at: url, to: old)
                FileManager.default.createFile(atPath: url.path, contents: nil)
                handle = try? FileHandle(forWritingTo: url)
            }
            _ = try? handle?.seekToEnd()
            handle?.write(s.data(using: .utf8)!)
        }
    }
}

public struct PeerInfo: Codable, Equatable, Sendable {
    public var id: String
    public var name: String
    public var lastSeen: Date?
}

/// Paired senders. Not thread-safe: used from the server queue.
public final class PeerStore {
    private struct Entry: Codable { var psk: String; var name: String; var last_seen: Date? }
    public let url: URL
    private var entries: [String: Entry] = [:]

    public init(directory: URL) {
        url = directory.appendingPathComponent("peers.json")
        if let d = try? Data(contentsOf: url) {
            let dec = JSONDecoder(); dec.dateDecodingStrategy = .iso8601
            entries = (try? dec.decode([String: Entry].self, from: d)) ?? [:]
        }
    }

    public func psk(_ id: String) -> Data? { entries[id].flatMap { Data(base64Encoded: $0.psk) } }
    public var peers: [PeerInfo] { entries.map { PeerInfo(id: $0.key, name: $0.value.name, lastSeen: $0.value.last_seen) }.sorted { $0.name < $1.name } }

    public func add(_ id: String, psk: Data, name: String) {
        entries[id] = Entry(psk: psk.base64EncodedString(), name: name, last_seen: Date()); save()
    }
    public func seen(_ id: String, name: String) {
        guard entries[id] != nil else { return }
        entries[id]!.name = name; entries[id]!.last_seen = Date(); save()
    }
    /// Forgets one sender, or every sender for `nil`. Returns how many were removed.
    @discardableResult public func forget(_ id: String?) -> Int {
        let n: Int
        if let id { n = entries.removeValue(forKey: id) == nil ? 0 : 1 } else { n = entries.count; entries.removeAll() }
        save(); return n
    }

    private func save() {
        let enc = JSONEncoder(); enc.dateEncodingStrategy = .iso8601; enc.outputFormatting = [.prettyPrinted, .sortedKeys]
        try? FileManager.default.createDirectory(at: url.deletingLastPathComponent(), withIntermediateDirectories: true,
                                                 attributes: [.posixPermissions: 0o700])
        FileManager.default.createFile(atPath: url.path, contents: try? enc.encode(entries), attributes: [.posixPermissions: 0o600])
    }
}

public enum ReceiverPaths {
    /// Development/tests: keep pairings somewhere else (`-supportDir PATH`).
    nonisolated(unsafe) public static var override: URL?
    public static var supportDir: URL {
        override ?? FileManager.default.urls(for: .applicationSupportDirectory, in: .userDomainMask)[0].appendingPathComponent("Panelin5K Receiver")
    }
}
