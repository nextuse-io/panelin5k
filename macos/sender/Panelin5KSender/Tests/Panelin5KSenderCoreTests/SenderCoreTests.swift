// SPDX-License-Identifier: GPL-3.0-only
// SPDX-FileCopyrightText: 2026 Joachim Seidl
import Network
import CoreVideo
import Metal
import Panelin5KProtocol
import XCTest
@testable import Panelin5KSenderCore

final class RectPlannerTests: XCTestCase {
    func mask(_ p: RectPlanner, _ tiles: [(Int, Int)]) -> [Bool] {
        var m = [Bool](repeating: false, count: p.tileCount)
        for (x, y) in tiles { m[y * p.tilesX + x] = true }
        return m
    }

    func testMergeProducesNonOverlappingCover() {
        let p = RectPlanner(width: 640, height: 384)  // 10 x 6 tiles
        let m = mask(p, [(0, 0), (1, 0), (0, 1), (1, 1), (5, 2), (5, 3), (6, 3), (9, 5)])
        let rects = p.mergeTiles(m, format: .bgra8)
        var covered = [Int](repeating: 0, count: 640 * 384)
        for r in rects { for y in r.y..<(r.y + r.h) { for x in r.x..<(r.x + r.w) { covered[y * 640 + x] += 1 } } }
        XCTAssertFalse(covered.contains { $0 > 1 }, "overlap")
        for ty in 0..<6 { for tx in 0..<10 {
            XCTAssertEqual(covered[(ty * 64) * 640 + tx * 64] == 1, m[ty * 10 + tx], "tile \(tx),\(ty)")
        } }
        XCTAssertTrue(rects.contains(PlannedRect(x: 0, y: 0, w: 128, h: 128, format: .bgra8)))
    }

    func testSmallChangeIsLosslessLargeIsFull() {
        let p = RectPlanner(width: 5120, height: 2880)
        let small = p.plan(changed: mask(p, [(3, 3), (4, 3)]))!
        XCTAssertEqual(small.rects, [PlannedRect(x: 192, y: 192, w: 128, h: 64, format: .bgra8)])
        XCTAssertFalse(p.hasLossyTiles)

        let all = p.plan(changed: [Bool](repeating: true, count: p.tileCount))!
        XCTAssertEqual(all.flags, .full)
        XCTAssertEqual(all.rects, [PlannedRect(x: 0, y: 0, w: 5120, h: 2880, format: .nv12)])
        XCTAssertTrue(p.hasLossyTiles)
    }

    func testMediumChangeIsNV12RectsThenRefined() {
        let p = RectPlanner(width: 5120, height: 2880)
        // 20 x 10 tiles = 200 tiles * 16 KiB = 3.1 MiB BGRA < 4 MiB budget -> BGRA
        var tiles: [(Int, Int)] = []
        for y in 0..<10 { for x in 0..<20 { tiles.append((x, y)) } }
        XCTAssertEqual(p.plan(changed: mask(p, tiles))!.rects.first?.format, .bgra8)
        // 40 x 20 tiles = 800 tiles (22% of the frame) -> NV12 rects, lossy
        tiles = []
        for y in 0..<20 { for x in 0..<40 { tiles.append((x, y)) } }
        let plan = p.plan(changed: mask(p, tiles))!
        XCTAssertEqual(plan.rects, [PlannedRect(x: 0, y: 0, w: 2560, h: 1280, format: .nv12)])
        XCTAssertEqual(p.lossy.filter { $0 }.count, 800)
        // nothing changes: refine in 8 MiB BGRA steps (512 tiles), then done
        let none = [Bool](repeating: false, count: p.tileCount)
        let r1 = p.plan(changed: none)!
        XCTAssertEqual(r1.flags, .refine)
        XCTAssertTrue(r1.rects.allSatisfy { $0.format == .bgra8 })
        XCTAssertEqual(r1.byteCount, 512 * 64 * 64 * 4)
        let r2 = p.plan(changed: none)!
        XCTAssertEqual(r2.byteCount, 288 * 64 * 64 * 4)
        XCTAssertNil(p.plan(changed: none))
    }

    func testCandidatesFromDirtyRects() {
        let p = RectPlanner(width: 640, height: 384)
        let c = p.candidates(for: [(x: 60, y: 60, w: 10, h: 10)])
        XCTAssertEqual(c.enumerated().filter { $0.element }.map(\.offset), [0, 1, 10, 11])
    }
}

final class FrameEncoderTests: XCTestCase {
    func makeBuffer(_ w: Int, _ h: Int, fill: (Int, Int) -> (UInt8, UInt8, UInt8)) -> CVPixelBuffer {
        var pb: CVPixelBuffer?
        CVPixelBufferCreate(nil, w, h, kCVPixelFormatType_32BGRA,
                            [kCVPixelBufferMetalCompatibilityKey: true, kCVPixelBufferIOSurfacePropertiesKey: [:]] as CFDictionary, &pb)
        CVPixelBufferLockBaseAddress(pb!, [])
        let base = CVPixelBufferGetBaseAddress(pb!)!.assumingMemoryBound(to: UInt8.self)
        let bpr = CVPixelBufferGetBytesPerRow(pb!)
        for y in 0..<h { for x in 0..<w {
            let (r, g, b) = fill(x, y)
            let p = base + y * bpr + x * 4
            p[0] = b; p[1] = g; p[2] = r; p[3] = 255
        } }
        CVPixelBufferUnlockBaseAddress(pb!, [])
        return pb!
    }

    func encode(_ e: FrameEncoder, _ pb: CVPixelBuffer, cand: [Bool], force: Bool, nv12Over: Int = 0) -> EncodedFrame {
        let exp = expectation(description: "encode")
        var out: EncodedFrame?
        e.encode(pb, candidates: cand, forceAll: force, nv12CandidateBytes: nv12Over) { out = $0; exp.fulfill() }
        wait(for: [exp], timeout: 5)
        return out!
    }

    /// CPU reference of PROTOCOL.md §6.3 (BT.709 full range, 2x2 average chroma).
    func refNV12(_ px: (Int, Int) -> (UInt8, UInt8, UInt8), w: Int, h: Int) -> [UInt8] {
        var out = [UInt8](repeating: 0, count: w * h * 3 / 2)
        for by in 0..<(h / 2) { for bx in 0..<(w / 2) {
            var cb = 0.0, cr = 0.0
            for dy in 0..<2 { for dx in 0..<2 {
                let (r8, g8, b8) = px(bx * 2 + dx, by * 2 + dy)
                let r = Double(r8) / 255, g = Double(g8) / 255, b = Double(b8) / 255
                let y = 0.2126 * r + 0.7152 * g + 0.0722 * b
                out[(by * 2 + dy) * w + bx * 2 + dx] = UInt8(max(0, min(255, (y * 255).rounded())))
                cb += (b - y) / 1.8556; cr += (r - y) / 1.5748
            } }
            out[w * h + by * w + bx * 2] = UInt8(max(0, min(255, (cb * 0.25 * 255 + 128).rounded())))
            out[w * h + by * w + bx * 2 + 1] = UInt8(max(0, min(255, (cr * 0.25 * 255 + 128).rounded())))
        } }
        return out
    }

    func testNV12MatchesReferenceAndDiffFindsChangedTile() throws {
        let w = 256, h = 128
        let e = try FrameEncoder(width: w, height: h)
        let pattern: (Int, Int) -> (UInt8, UInt8, UInt8) = { x, y in (UInt8(x & 255), UInt8(y * 2 & 255), UInt8((x * 3 + y) & 255)) }
        let f1 = encode(e, makeBuffer(w, h, fill: pattern), cand: [], force: true)
        let nv = try XCTUnwrap(f1.nv12)
        let got = [UInt8](UnsafeBufferPointer(start: nv.buffer.contents().assumingMemoryBound(to: UInt8.self), count: w * h * 3 / 2))
        let want = refNV12(pattern, w: w, h: h)
        let maxErr = zip(got, want).map { abs(Int($0) - Int($1)) }.max()!
        XCTAssertLessThanOrEqual(maxErr, 1, "NV12 deviates from reference by \(maxErr)")
        nv.done()

        // reference now holds frame 1; change one pixel in tile (2,1) and diff all tiles
        let pattern2: (Int, Int) -> (UInt8, UInt8, UInt8) = { x, y in (x == 150 && y == 70) ? (0, 0, 0) : pattern(x, y) }
        let all = [Bool](repeating: true, count: e.tilesX * e.tilesY)
        let f2 = encode(e, makeBuffer(w, h, fill: pattern2), cand: all, force: false, nv12Over: 1 << 30)
        XCTAssertEqual(f2.changed.enumerated().filter { $0.element }.map(\.offset), [1 * e.tilesX + 2])
        XCTAssertNil(f2.nv12)
        // BGRA readback from the reference matches the new content
        let px = e.bgraData(x: 150, y: 70, w: 2, h: 1)
        XCTAssertEqual(Array(px.prefix(4)), [0, 0, 0, 255])
        let (r, g, b) = pattern(151, 70)
        XCTAssertEqual(Array(px.suffix(4)), [b, g, r, 255])
    }
}

final class VBlankPacerTests: XCTestCase {
    func testOneFramePerVblank() {
        var p = VBlankPacer()
        let period: UInt64 = 16_666_667
        p.vblank(periodNs: period, lastNs: 1_000_000_000)       // receiver clock
        let offset: Int64 = 500_000_000                          // receiver = sender + 0.5 s
        // pipeline start -> applied = 10 ms
        for i in 0..<3 { p.observe(startNs: UInt64(400_000_000 + i), appliedNs: UInt64(910_000_000 + i), offset: offset) }
        XCTAssertTrue(p.isReady)
        // sender t such that receiver time = 1.000 s exactly (on a vblank)
        let t0: UInt64 = 500_000_000
        guard case .go(let k1) = p.admit(nowNs: t0, offset: offset) else { return XCTFail("first frame must go") }
        p.commit(k1)
        // 5 ms later: lands in the same slot -> wait
        guard case .wait(let until) = p.admit(nowNs: t0 + 5_000_000, offset: offset) else { return XCTFail("must wait") }
        XCTAssertGreaterThan(until, t0 + 5_000_000)
        // at the suggested time the next slot is open
        guard case .go(let k2) = p.admit(nowNs: until, offset: offset) else { return XCTFail("must go at until") }
        XCTAssertEqual(k2, k1! + 1)
    }

    func testSlotsSurviveVblankUpdates() {
        var p = VBlankPacer()
        let period: UInt64 = 16_666_667
        p.vblank(periodNs: period, lastNs: 1_000_000_000)
        for i in 0..<3 { p.observe(startNs: UInt64(i), appliedNs: UInt64(10_000_000 + i), offset: 0) }
        guard case .go(let k1) = p.admit(nowNs: 2_000_000_000, offset: 0) else { return XCTFail() }
        p.commit(k1)
        // a vblank message one second later (60 periods, slightly drifted phase)
        p.vblank(periodNs: period, lastNs: 2_000_000_020 + 3 * period)
        guard case .go(let k2) = p.admit(nowNs: 2_000_000_000 + period, offset: 0) else { return XCTFail("next slot must open after update") }
        XCTAssertEqual(k2, k1! + 1)
    }

    func testNotReadyAlwaysGoes() {
        let p = VBlankPacer()
        XCTAssertEqual(p.admit(nowNs: 1, offset: 0), .go(slot: nil))
    }
}

final class DiscoveryTests: XCTestCase {
    func testDedupeById() {
        let ep = NWEndpoint.hostPort(host: "::1", port: 1)
        let a = DiscoveredReceiver(endpoint: ep, txt: ["id": "AAA", "name": "iMac 5K"])
        let b = DiscoveredReceiver(endpoint: ep, txt: ["id": "aaa", "name": "iMac 5K (2)"])    // stale / legacy duplicate
        let c = DiscoveredReceiver(endpoint: ep, txt: ["id": "bbb", "name": "Other iMac"])
        let out = Discovery.dedupe([a, b, c])
        XCTAssertEqual(out.map(\.name), ["iMac 5K", "Other iMac"])
    }
}

final class VirtualDisplaySerialTests: XCTestCase {
    func testSerialIsStableAndCaseInsensitive() {
        let a = VirtualDisplay.stableSerial(for: "aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee")
        XCTAssertEqual(a, VirtualDisplay.stableSerial(for: "AAAAAAAA-BBBB-CCCC-DDDD-EEEEEEEEEEEE"))
        XCTAssertNotEqual(a, VirtualDisplay.stableSerial(for: "11111111-2222-3333-4444-555555555555"))
    }
}

final class LatencyFramesTests: XCTestCase {
    func testFramesRoundedToTenth() {
        XCTAssertEqual(LatencyFrames.frames(ms: 33.333), 2.0, accuracy: 1e-9)
        XCTAssertEqual(LatencyFrames.frames(ms: 40), 2.4, accuracy: 1e-9)
        XCTAssertEqual(LatencyFrames.frames(ms: 16.667), 1.0, accuracy: 1e-9)
    }
    func testText() {
        XCTAssertEqual(LatencyFrames.text(ms: 33.3, locale: Locale(identifier: "en_US")), "2 frames")
        XCTAssertEqual(LatencyFrames.text(ms: 40, locale: Locale(identifier: "de_DE")), "2,4 frames")
        XCTAssertEqual(LatencyFrames.text(ms: 16.7, locale: Locale(identifier: "en_US")), "1 frame")
    }
}
