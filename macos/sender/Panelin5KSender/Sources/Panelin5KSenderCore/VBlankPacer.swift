// SPDX-License-Identifier: GPL-3.0-only
// SPDX-FileCopyrightText: 2026 Joachim Seidl
// at most one frame per receiver vblank (PROTOCOL.md §5.2).
//
// The receiver presents the newest applied frame at each vblank; a frame must be applied at least
// `leadNs` before a vblank to make it (about 6–9 ms on the iMac/Hyprland receiver). Sending
// two frames into the same vblank slot only wastes link bandwidth and queues the second behind the
// first, so the sender holds a newer capture (latest wins, damage merged) until it would land in the
// next slot. Content timing is unchanged: a held frame would have been shown at the same vblank anyway.
//
// Times: sender clock (`PLClock`) and receiver clock, related by the §5.3 offset (receiver - sender).
import Foundation

public struct VBlankPacer {
    /// Required time between "applied" and the vblank it should be presented at.
    public var leadNs: Int64 = 7_000_000
    public private(set) var periodNs: Int64 = 0
    var lastVblankNs: Int64 = 0                 // receiver clock
    var pipelineNs: Double = 0                  // EMA: pump start (sender) -> applied (receiver), offset-corrected
    var samples = 0
    var lastSlot = Int64.min
    public init() {}

    public var refreshHz: Double { periodNs > 0 ? 1e9 / Double(periodNs) : .nan }
    public var isReady: Bool { periodNs > 0 && samples >= 3 }

    /// Updates period and phase. Slot numbers stay on one fixed grid: the anchor moves by whole
    /// periods only, so slots already committed keep their meaning across updates.
    public mutating func vblank(periodNs: UInt64, lastNs: UInt64) {
        let p = Int64(periodNs), last = Int64(lastNs)
        guard p > 0 else { return }
        if self.periodNs == 0 {
            lastVblankNs = last
        } else {
            let n = (Double(last - lastVblankNs) / Double(p)).rounded()
            lastVblankNs = last - Int64(n * Double(p))      // same grid, phase refreshed
        }
        self.periodNs = p
    }

    /// Feed one measurement: the frame's pipeline start (sender clock) and its `applied_ns` (receiver clock).
    public mutating func observe(startNs: UInt64, appliedNs: UInt64, offset: Int64) {
        let d = Double(Int64(appliedNs) - offset - Int64(startNs))
        guard d > 0, d < 200e6 else { return }
        pipelineNs = samples == 0 ? d : pipelineNs * 0.85 + d * 0.15
        samples += 1
    }

    /// The vblank index a frame started now would be presented at.
    func slot(startNs: UInt64, offset: Int64) -> Int64 {
        let applied = Double(Int64(startNs) + offset) + pipelineNs
        let x = (applied + Double(leadNs) - Double(lastVblankNs)) / Double(periodNs)
        return Int64(x.rounded(.up))
    }

    public enum Decision: Equatable { case go(slot: Int64?), wait(untilNs: UInt64) }

    /// Should a frame start now? `.wait` gives the sender time at which the next slot opens.
    public func admit(nowNs: UInt64, offset: Int64?) -> Decision {
        guard isReady, let offset else { return .go(slot: nil) }
        let k = slot(startNs: nowNs, offset: offset)
        if k > lastSlot { return .go(slot: k) }
        // earliest start whose applied time + lead passes vblank `lastSlot`
        let edge = Double(lastVblankNs) + Double(lastSlot) * Double(periodNs) - Double(leadNs) - Double(offset) - pipelineNs
        let t = UInt64(max(Double(nowNs) + 500_000, edge + 250_000))
        return .wait(untilNs: t)
    }

    public mutating func commit(_ slot: Int64?) { if let slot { lastSlot = max(lastSlot, slot) } }

    public var debugDescription: String {
        String(format: "period %.3f ms pipeline %.2f ms samples %d lastSlot %lld lastVblank %lld", Double(periodNs) / 1e6, pipelineNs / 1e6, samples, lastSlot, lastVblankNs)
    }
    public func debugSlot(nowNs: UInt64, offset: Int64) -> Int64 { slot(startNs: nowNs, offset: offset) }
}
