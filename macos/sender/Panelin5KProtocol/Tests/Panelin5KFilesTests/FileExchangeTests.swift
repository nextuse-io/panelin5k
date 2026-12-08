// SPDX-License-Identifier: GPL-3.0-only
// SPDX-FileCopyrightText: 2026 Joachim Seidl
// File exchange engine on loopback: two engines, each with its own drop folder and listener.
import Darwin
import XCTest
import Panelin5KProtocol
@testable import Panelin5KFiles

final class FileExchangeTests: XCTestCase {
    var tmp: URL!
    let sid = UUID(), key = Data((0..<32).map { UInt8($0) })
    var a: FileExchange!, b: FileExchange!
    var aEvents: [String] = [], bEvents: [String] = []
    let lock = NSLock()

    override func setUpWithError() throws {
        tmp = FileManager.default.temporaryDirectory.appendingPathComponent("p5k-files-\(UUID().uuidString)")
        try FileManager.default.createDirectory(at: tmp.appendingPathComponent("a"), withIntermediateDirectories: true)
        try FileManager.default.createDirectory(at: tmp.appendingPathComponent("b"), withIntermediateDirectories: true)
    }
    override func tearDown() { a?.stop(); b?.stop(); try? FileManager.default.removeItem(at: tmp) }

    var rootA: URL { tmp.appendingPathComponent("a") }
    var rootB: URL { tmp.appendingPathComponent("b") }

    final class Ports: @unchecked Sendable { var a: UInt16 = 0, b: UInt16 = 0 }

    /// Starts engines; each one's link points at the other's listener. With `startA: false`, only B runs
    /// and tests start A themselves (with `peerPort`).
    func start(startA: Bool = true) throws {
        let ports = Ports()
        let sid = self.sid, key = self.key
        b = try FileExchange(root: rootB, listenPort: 0, pollInterval: 0.1,
                             link: { FilesCreds(sessionID: sid, key: key, host: "::1", port: ports.a, iface: nil, peerName: "Mac") },
                             onEvent: { [unowned self] e in lock.lock(); bEvents.append(Self.describe(e)); lock.unlock() })
        ports.b = b.listenPort
        if startA {
            a = try FileExchange(root: rootA, listenPort: 0, pollInterval: 0.1,
                                 link: { FilesCreds(sessionID: sid, key: key, host: "::1", port: ports.b, iface: nil, peerName: "iMac") },
                                 onEvent: { [unowned self] e in lock.lock(); aEvents.append(Self.describe(e)); lock.unlock() })
            ports.a = a.listenPort
        }
    }

    /// A sender-only engine (no listener) that pushes to B.
    func startPushOnly() throws {
        let sid = self.sid, key = self.key, port = b.listenPort
        a = try FileExchange(root: rootA, listenPort: nil, pollInterval: 0.1,
                             link: { FilesCreds(sessionID: sid, key: key, host: "::1", port: port, iface: nil, peerName: "iMac") })
    }

    static func describe(_ e: FilesEvent) -> String {
        switch e {
        case .received(let u, _): return "received \(u.lastPathComponent)"
        case .sent(let u): return "sent \(u.lastPathComponent)"
        case .failed(let u, let m): return "failed \(u.lastPathComponent) \(m)"
        }
    }

    func wait(_ what: String, timeout: TimeInterval = 10, _ cond: () -> Bool) {
        let end = Date().addingTimeInterval(timeout)
        while !cond() && Date() < end { Thread.sleep(forTimeInterval: 0.05) }
        XCTAssertTrue(cond(), "timed out: \(what)")
    }

    func write(_ root: URL, _ rel: String, _ data: Data, mtime: Date? = nil) throws {
        let u = root.appendingPathComponent(rel)
        try FileManager.default.createDirectory(at: u.deletingLastPathComponent(), withIntermediateDirectories: true)
        try data.write(to: u)
        if let mtime { try FileManager.default.setAttributes([.modificationDate: mtime], ofItemAtPath: u.path) }
    }
    func read(_ root: URL, _ rel: String) -> Data? { try? Data(contentsOf: root.appendingPathComponent(rel)) }
    func exists(_ root: URL, _ rel: String) -> Bool { FileManager.default.fileExists(atPath: root.appendingPathComponent(rel).path) }
    func names(_ root: URL) -> [String] { FileExchange.scan(root) }

    func testFileArrivesWithMtimeAndSubfolder() throws {
        try start()
        let when = Date(timeIntervalSince1970: 1_700_000_000.123)
        try write(rootA, "docs/notes/hello.txt", Data("Panelin".utf8), mtime: when)
        try write(rootA, "empty.bin", Data())
        wait("hello") { read(rootB, "docs/notes/hello.txt") == Data("Panelin".utf8) }
        wait("empty") { exists(rootB, "empty.bin") }
        let k = try XCTUnwrap(FileExchange.key(rootB.appendingPathComponent("docs/notes/hello.txt")))
        let ka = try XCTUnwrap(FileExchange.key(rootA.appendingPathComponent("docs/notes/hello.txt")))
        XCTAssertEqual(k.mtime, ka.mtime, "mtime is preserved")
        XCTAssertEqual(names(rootB), ["docs/notes/hello.txt", "empty.bin"], "no partial files left")
    }

    func testBothDirectionsAndNoEcho() throws {
        try start()
        try write(rootA, "a.txt", Data("from a".utf8))
        try write(rootB, "b.txt", Data("from b".utf8))
        wait("a→b") { read(rootB, "a.txt") != nil }
        wait("b→a") { read(rootA, "b.txt") != nil }
        Thread.sleep(forTimeInterval: 1.0)       // many poll rounds: nothing may bounce back
        XCTAssertEqual(names(rootA), ["a.txt", "b.txt"]); XCTAssertEqual(names(rootB), ["a.txt", "b.txt"])
        lock.lock(); defer { lock.unlock() }
        XCTAssertEqual(aEvents.filter { $0.hasPrefix("sent") }, ["sent a.txt"])
        XCTAssertEqual(bEvents.filter { $0.hasPrefix("sent") }, ["sent b.txt"])
    }

    func testConflictKeepsBothWithPeerTag() throws {
        try start(startA: false)
        try write(rootB, "notes.txt", Data("mine".utf8))
        try write(rootB, "README", Data("readme b".utf8))
        try startPushOnly()
        try write(rootA, "notes.txt", Data("theirs".utf8))
        try write(rootA, "README", Data("readme a".utf8))
        // B names a copy after the peer that sent it; B's link says the peer is "Mac".
        wait("conflict copies") { exists(rootB, "notes (from Mac).txt") && exists(rootB, "README (from Mac)") }
        XCTAssertEqual(read(rootB, "notes (from Mac).txt"), Data("theirs".utf8))
        XCTAssertEqual(read(rootB, "README (from Mac)"), Data("readme a".utf8))
        XCTAssertEqual(read(rootB, "notes.txt"), Data("mine".utf8), "the original is untouched")
    }

    func testIdenticalFileIsSkipped() throws {
        try start()
        let when = Date(timeIntervalSince1970: 1_650_000_000)
        try write(rootA, "same.txt", Data("same".utf8), mtime: when)
        try write(rootB, "same.txt", Data("same".utf8), mtime: when)
        try write(rootA, "marker.txt", Data("m".utf8))
        wait("marker") { exists(rootB, "marker.txt") }
        XCTAssertEqual(names(rootB), ["marker.txt", "same.txt"], "no conflict copy for an identical file")
    }

    func testEditRoundTripReplacesInPlace() throws {
        try start()
        try write(rootA, "doc.txt", Data("v1".utf8))
        wait("v1 at b") { read(rootB, "doc.txt") == Data("v1".utf8) }
        Thread.sleep(forTimeInterval: 0.5)
        try write(rootB, "doc.txt", Data("v2 edited on b".utf8), mtime: Date().addingTimeInterval(5))
        wait("v2 back at a") { read(rootA, "doc.txt") == Data("v2 edited on b".utf8) }
        Thread.sleep(forTimeInterval: 0.5)
        try write(rootA, "doc.txt", Data("v3 edited on a again".utf8), mtime: Date().addingTimeInterval(10))
        wait("v3 at b") { read(rootB, "doc.txt") == Data("v3 edited on a again".utf8) }
        Thread.sleep(forTimeInterval: 1.0)       // a stale resend must not overwrite the newest edit
        XCTAssertEqual(read(rootA, "doc.txt"), Data("v3 edited on a again".utf8))
        XCTAssertEqual(names(rootA), ["doc.txt"]); XCTAssertEqual(names(rootB), ["doc.txt"], "no (from …) duplicates")
        lock.lock(); defer { lock.unlock() }
        XCTAssertEqual(bEvents.filter { $0.hasPrefix("sent") }.count, 1, "v2 is sent once, not every round")
    }

    func testLargeFileAcrossTheFlowControlWindow() throws {
        try start()
        a.sendLimit = 0
        var big = Data(count: 20 << 20)
        big.withUnsafeMutableBytes { p in for i in stride(from: 0, to: p.count, by: 4096) { p[i] = UInt8(truncatingIfNeeded: i / 4096) } }
        try write(rootA, "big.bin", big)
        wait("20 MiB", timeout: 30) { read(rootB, "big.bin") == big }
        XCTAssertEqual(names(rootB), ["big.bin"])
    }

    func testSendLimitPaces() {
        let l = FileExchange.Limiter()
        l.limit = 2_000_000
        let t0 = Date()
        l.allow(4_000_000)                                   // a chunk over the cap goes through once
        XCTAssertLessThan(Date().timeIntervalSince(t0), 0.2)
        l.allow(4_000_000)                                   // the next waits for the next window
        XCTAssertGreaterThan(Date().timeIntervalSince(t0), 0.5)
        l.limit = 0
        let t1 = Date(); l.allow(1 << 30)
        XCTAssertLessThan(Date().timeIntervalSince(t1), 0.2)
    }

    func testResumesFromAPartialFile() throws {
        try start(startA: false)
        let data = Data((0..<300_000).map { UInt8(truncatingIfNeeded: $0 &* 7) })
        // B holds the first 100 000 bytes as a partial file from an interrupted transfer
        try write(rootB, ".r.bin.panelin5k-partial", data.prefix(100_000))
        try startPushOnly()
        try write(rootA, "r.bin", data)
        wait("resumed file") { read(rootB, "r.bin") == data }
        XCTAssertEqual(names(rootB), ["r.bin"])
    }

    // MARK: protocol checks against the listener

    func connectRaw(token: Data, session: UUID? = nil) throws -> FilesConn {
        let fd = try FilesNet.connect(host: "::1", port: b.listenPort, iface: nil)
        let c = FilesConn(fd: fd)
        try c.write(ChannelHello(channel: .files, stripeIndex: 0, stripeCount: 1, sessionID: session ?? sid, token: token).encode())
        return c
    }

    func testRejectsBadTokenAndWrongSession() throws {
        try start(startA: false)
        for c in [try connectRaw(token: Data(repeating: 1, count: 32)),
                  try connectRaw(token: PLCrypto.filesToken(sessionKey: key), session: UUID())] {
            try? c.write(msg: .offer(id: 1, path: "evil.txt", size: 1, mtimeNs: 1, baseMtimeNs: nil))
            XCTAssertThrowsError(try c.readMsg(timeout: 3))     // the listener closes at once
            c.close()
        }
        XCTAssertFalse(exists(rootB, "evil.txt"))
    }

    func testRejectsBadPathsAndOutOfOrderData() throws {
        try start(startA: false)
        let c = try connectRaw(token: PLCrypto.filesToken(sessionKey: key))
        defer { c.close() }
        for (i, p) in ["../evil.txt", "/etc/x", "a/../../b", "a//b", ""].enumerated() {
            try c.write(msg: .offer(id: UInt32(i + 1), path: p, size: 1, mtimeNs: 1, baseMtimeNs: nil))
            guard case .error(_, let code, _)? = try c.readMsg(timeout: 3) else { return XCTFail("no error for \(p)") }
            XCTAssertEqual(code, "bad_path", p)
        }
        // data out of order aborts the transfer and removes the partial file
        try c.write(msg: .offer(id: 9, path: "o.bin", size: 100, mtimeNs: 5, baseMtimeNs: nil))
        guard case .accept(9, 0)? = try c.readMsg(timeout: 3) else { return XCTFail("no accept") }
        try c.write(record: .data(FileDataHeader(fileID: 9, offset: 50, dataLen: 4), Data([1, 2, 3, 4])))
        guard case .error(9, "aborted", _)? = try c.readMsg(timeout: 3) else { return XCTFail("no abort") }
        XCTAssertTrue(names(rootB).isEmpty)
        XCTAssertFalse(exists(rootB, ".o.bin.panelin5k-partial"))
    }
}
