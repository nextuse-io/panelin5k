// SPDX-License-Identifier: GPL-3.0-only
// SPDX-FileCopyrightText: 2026 Joachim Seidl
import XCTest
import Panelin5KProtocol
@testable import Panelin5KReceiverCore

/// Builds a part the way the sender puts it on the wire (descriptor + data per rect), parsed by PartParser.
private func part(seq: UInt64, index: Int = 0, count: Int = 1, stripe: Int? = nil, flags: FrameHeader.Flags = [],
                  rects: [(Int, Int, Int, Int, RectDesc.Format)], canvas: (Int, Int) = (64, 32)) throws -> ReceivedPart {
    var payload = Data()
    for (x, y, w, h, f) in rects {
        let len = RectDesc.expectedLen(w: UInt16(w), h: UInt16(h), format: f)
        payload.append(RectDesc(x: UInt16(x), y: UInt16(y), w: UInt16(w), h: UInt16(h), format: f, dataLen: len).encode())
        payload.append(Data(repeating: 0x80, count: Int(len)))
    }
    let buf = PayloadBuffer.heap(payload.count)
    payload.withUnsafeBytes { buf.bytes.copyMemory(from: $0.baseAddress!, byteCount: payload.count) }
    let h = FrameHeader(kind: .rects, flags: flags, seq: seq, captureTsNs: 1, sendTsNs: 2, canvasW: UInt16(canvas.0), canvasH: UInt16(canvas.1),
                        partIndex: UInt16(index), partCount: UInt16(count), rectCount: UInt16(rects.count), payloadLen: UInt32(payload.count))
    let r = try PartParser.rects(in: buf, length: payload.count, count: rects.count, canvasW: canvas.0, canvasH: canvas.1)
    return ReceivedPart(header: h, rects: r, buffer: buf, rxNs: 100 + seq, stripe: stripe ?? index % 2)
}

final class AssemblerTests: XCTestCase {
    func makeAsm() -> FrameAssembler { FrameAssembler(canvasW: 64, canvasH: 32, stripes: 2, maxInflight: 2) }

    func testFullFrameThenDeltaInOrder() throws {
        var a = makeAsm()
        let f1 = try a.add(part(seq: 1, flags: .full, rects: [(0, 0, 64, 32, .nv12)]))
        XCTAssertEqual(f1.map(\.seq), [1])
        XCTAssertEqual(f1[0].parts[0].1[0].offset, RectDesc.size)
        let f2 = try a.add(part(seq: 2, rects: [(0, 0, 8, 8, .bgra8), (8, 0, 8, 8, .nv12)]))
        XCTAssertEqual(f2.map(\.seq), [2])
        XCTAssertEqual(f2[0].rectCount, 2)
    }

    func testPartsAcrossStripesReassembleAndReleaseInOrder() throws {
        var a = makeAsm()
        XCTAssertTrue(try a.add(part(seq: 1, index: 1, count: 2, flags: .full, rects: [(0, 16, 64, 16, .nv12)])).isEmpty)
        // frame 2 completes before frame 1: held back
        XCTAssertTrue(try a.add(part(seq: 2, rects: [(0, 0, 2, 2, .nv12)])).isEmpty)
        let done = try a.add(part(seq: 1, index: 0, count: 2, flags: .full, rects: [(0, 0, 64, 16, .nv12)]))
        XCTAssertEqual(done.map(\.seq), [1, 2])
        XCTAssertEqual(done[0].parts.count, 2)
    }

    func testViolations() throws {
        var a = makeAsm()
        XCTAssertThrowsError(try a.add(part(seq: 1, rects: [(0, 0, 2, 2, .nv12)])), "first frame not FULL")
        a = makeAsm()
        XCTAssertThrowsError(try a.add(part(seq: 1, flags: .full, rects: [(0, 0, 32, 32, .nv12)])), "FULL must cover the canvas")
        a = makeAsm()
        XCTAssertThrowsError(try a.add(part(seq: 1, index: 0, count: 2, stripe: 1, flags: .full, rects: [(0, 0, 64, 16, .nv12)])), "wrong stripe")
        a = makeAsm()
        _ = try a.add(part(seq: 1, flags: .full, rects: [(0, 0, 64, 32, .nv12)]))
        XCTAssertThrowsError(try a.add(part(seq: 1, flags: .full, rects: [(0, 0, 64, 32, .nv12)])), "repeated seq")
        XCTAssertThrowsError(try a.add(part(seq: 2, rects: [(0, 0, 8, 8, .bgra8), (4, 4, 8, 8, .bgra8)])), "overlap")
        a = makeAsm()
        XCTAssertThrowsError(try a.add(part(seq: 1, flags: .full, rects: [(0, 0, 64, 30, .nv12)], canvas: (64, 30))), "canvas mismatch")
    }

    func testParserRejectsBadPayloads() throws {
        XCTAssertThrowsError(try part(seq: 1, rects: [(1, 0, 2, 2, .nv12)]), "odd NV12 x")
        XCTAssertThrowsError(try part(seq: 1, rects: [(60, 0, 8, 2, .bgra8)]), "out of bounds")
        let buf = PayloadBuffer.heap(RectDesc.size + 16 + 1)
        let d = RectDesc(x: 0, y: 0, w: 2, h: 2, format: .bgra8, dataLen: 16).encode() + Data(repeating: 0, count: 17)
        d.withUnsafeBytes { buf.bytes.copyMemory(from: $0.baseAddress!, byteCount: d.count) }
        XCTAssertThrowsError(try PartParser.rects(in: buf, length: d.count, count: 1, canvasW: 64, canvasH: 32), "trailing bytes")
    }
}

/// Same cases as linux/receiver/src/stats.rs tests: both receivers classify skipped frames identically.
final class SkipClassifierTests: XCTestCase {
    let P: UInt64 = 16_666_667, MS: UInt64 = 1_000_000

    func testTwoFramesInOneRefreshAreSuperseded() {
        var c = SkipClassifier()
        c.applied(1, at: 0)
        XCTAssertTrue(c.presented(1, at: 20 * MS, periodNs: P) == (0, 0))
        c.applied(2, at: 10 * MS); c.applied(3, at: 15 * MS)
        XCTAssertTrue(c.presented(3, at: 20 * MS + P, periodNs: P) == (1, 0))
    }

    func testFrameThatMissedItsRefreshIsLate() {
        var c = SkipClassifier()
        c.applied(1, at: 0)
        XCTAssertTrue(c.presented(1, at: 20 * MS, periodNs: P) == (0, 0))
        c.applied(2, at: 5 * MS); c.applied(3, at: 5 * MS + P)
        XCTAssertTrue(c.presented(3, at: 20 * MS + 2 * P, periodNs: P) == (0, 1))
    }

    func testBurstAfterIdleIsSupersededNotLate() {
        var c = SkipClassifier()
        c.applied(1, at: 0)
        XCTAssertTrue(c.presented(1, at: 20 * MS, periodNs: P) == (0, 0))
        c.applied(2, at: 1000 * MS); c.applied(3, at: 1002 * MS)
        XCTAssertTrue(c.presented(3, at: 1022 * MS, periodNs: P) == (1, 0))
    }

    func testStatsMessageHasTheLinuxFields() {
        var s = SessionStats()
        s.refreshNs = 16_672_000
        s.didApply(1, bytes: 100, at: PLClock.now())
        s.didPresent(1, at: PLClock.now() + 5 * MS, rxNs: PLClock.now())
        let (snap, json) = s.take()
        XCTAssertEqual(snap.refreshHz, 59.98, accuracy: 0.01)
        for k in ["refresh_hz", "updates_per_s", "applied_fps", "superseded", "late", "dropped", "active", "gbit_s",
                  "recv_to_present_ms_p50", "recv_to_present_ms_p95", "session_s", "active_s", "idle_s", "active_updates_per_s",
                  "total_applied", "total_presented", "total_superseded", "total_late"] {
            XCTAssertNotNil(json[k], "stats lacks \(k)")
        }
        XCTAssertEqual(json["active"] as? Bool, true)
        XCTAssertEqual(s.take().1["active"] as? Bool, false)
    }

    func testOnlyCtrlArrowsStayLocal() {
        XCTAssertTrue(KeyRouting.staysLocal(keyCode: 123, control: true, command: false, option: false))    // Ctrl+Left
        XCTAssertTrue(KeyRouting.staysLocal(keyCode: 124, control: true, command: false, option: false))    // Ctrl+Right
        XCTAssertFalse(KeyRouting.staysLocal(keyCode: 123, control: false, command: false, option: false))  // Left
        XCTAssertFalse(KeyRouting.staysLocal(keyCode: 49, control: false, command: true, option: false))    // Cmd+Space
        XCTAssertFalse(KeyRouting.staysLocal(keyCode: 49, control: true, command: false, option: false))    // Ctrl+Space
        XCTAssertFalse(KeyRouting.staysLocal(keyCode: 126, control: true, command: false, option: false))   // Ctrl+Up
        XCTAssertFalse(KeyRouting.staysLocal(keyCode: 124, control: true, command: true, option: false))    // Cmd+Ctrl+Right
        XCTAssertFalse(KeyRouting.staysLocal(keyCode: 123, control: true, command: false, option: true))    // Ctrl+Opt+Left
    }
}
