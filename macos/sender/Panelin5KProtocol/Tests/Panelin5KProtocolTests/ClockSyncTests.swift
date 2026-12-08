// SPDX-License-Identifier: GPL-3.0-only
// SPDX-FileCopyrightText: 2026 Joachim Seidl
import XCTest
@testable import Panelin5KProtocol

/// the clock offset follows drift between the two machines.
final class ClockSyncTests: XCTestCase {
    /// A pong for a ping sent at sender time `t1`, receiver clock = sender * (1 + ppm) + base, one-way `oneWay` ns.
    private func sample(_ t1: UInt64, ppm: Double, base: Int64, oneWay: UInt64) -> ClockSample {
        func rx(_ t: UInt64) -> UInt64 { UInt64(Int64(Double(t) * (1 + ppm / 1e6)) + base) }
        let t2 = rx(t1 + oneWay), t3 = rx(t1 + oneWay + 10_000)
        return ClockSample(t1: t1, t2: t2, t3: t3, t4: t1 + 2 * oneWay + 10_000)
    }

    func testFollowsDrift() {
        var c = ClockSync()
        let start: UInt64 = 1_000_000_000_000, ppm = 300.0, base: Int64 = 5_000_000_000
        for i in 0..<40 {
            // every 4th round trip is slow (queueing): those must not bend the fit
            let slow = i % 4 == 3
            c.add(sample(start + UInt64(i) * 1_000_000_000, ppm: ppm, base: base, oneWay: slow ? 900_000 : 150_000))
        }
        XCTAssertEqual(c.driftPPM ?? 0, ppm, accuracy: 5)
        let t = start + 45_000_000_000   // 5 s after the last sample
        let truth = Int64(Double(t) * ppm / 1e6) + base
        XCTAssertEqual(Double(c.offset(at: t)!), Double(truth), accuracy: 100_000)   // within 0.1 ms
        // the plain min-RTT estimate is up to 16 s stale: ~4.8 ms off at 300 ppm
        XCTAssertGreaterThan(abs(Double(c.minRTTOffset! - truth)), 1_000_000)
    }

    func testKeepsFitThroughSlowBurst() {
        var c = ClockSync()
        let start: UInt64 = 1_000_000_000_000
        for i in 0..<30 { c.add(sample(start + UInt64(i) * 1_000_000_000, ppm: -40, base: 0, oneWay: 150_000)) }
        let before = c.driftPPM
        XCTAssertNotNil(before)
        // a new, much better round trip makes every older sample "slow": no new fit, but the old one stays
        c.add(sample(start + 30_000_000_000, ppm: -40, base: 0, oneWay: 20_000))
        XCTAssertEqual(c.driftPPM ?? 0, before ?? 1, accuracy: 0.001)
    }

    func testFewSamplesFallBackToMinRTT() {
        var c = ClockSync()
        for i in 0..<3 { c.add(sample(UInt64(i) * 1_000_000_000, ppm: 0, base: 1000, oneWay: 100_000 + UInt64(i) * 1000)) }
        XCTAssertNil(c.driftPPM)
        XCTAssertEqual(c.offset(at: 0), c.minRTTOffset)
    }
}
