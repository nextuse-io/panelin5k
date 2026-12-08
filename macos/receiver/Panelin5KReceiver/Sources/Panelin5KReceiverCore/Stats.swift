// SPDX-License-Identifier: GPL-3.0-only
// SPDX-FileCopyrightText: 2026 Joachim Seidl
// Session counters and the once-a-second `stats` message, ported from linux/receiver/src/stats.rs so
// both receivers report the same fields (superseded vs late, active time, recv->present p50/p95).
import Foundation
import Panelin5KProtocol

/// Splits frames skipped between two presented frames into superseded (harmless) and late (visible stutter).
/// Same definition as linux/receiver `SkipClassifier`: with P presented at t_P and the next presented S at t_S,
/// n = round((t_S - t_P) / refresh); skipped k is late if applied_k + min_latency <= t_S - refresh, at most n - 1.
public struct SkipClassifier {
    private var applied: [(seq: UInt64, t: UInt64)] = []
    private var last: (seq: UInt64, t: UInt64)?
    private var minLat: UInt64 = 0
    public init() {}

    public mutating func applied(_ seq: UInt64, at t: UInt64) {
        if applied.count >= 4096 { applied.removeFirst() }
        applied.append((seq, t))
    }

    /// Returns (superseded, late) for the frames skipped since the previously presented one.
    public mutating func presented(_ seq: UInt64, at t: UInt64, periodNs: UInt64) -> (superseded: UInt64, late: UInt64) {
        let prev = last?.seq ?? 0
        if let a = applied.first(where: { $0.seq == seq }) {
            let lat = t &- min(t, a.t)
            minLat = minLat == 0 ? lat : min(minLat, lat)
        }
        let skipped = seq > prev + 1 ? seq - prev - 1 : 0
        var n: UInt64 = 1
        if let l = last, periodNs > 0 { n = max(1, UInt64((Double(t &- min(t, l.t)) / Double(periodNs)).rounded())) }
        var late: UInt64 = 0
        if n > 1, skipped > 0 {
            let deadline = t > periodNs ? t - periodNs : 0
            let could = UInt64(applied.filter { $0.seq > prev && $0.seq < seq && $0.t + minLat <= deadline }.count)
            late = min(could, n - 1, skipped)
        }
        applied.removeAll { $0.seq <= seq }
        last = (seq, t)
        return (skipped - late, late)
    }
}

/// Per-session counters (owned by the server queue).
public struct SessionStats {
    public var applied: UInt64 = 0, presented: UInt64 = 0, superseded: UInt64 = 0, late: UInt64 = 0, bytes: UInt64 = 0
    public var latMs: [Double] = []
    /// Applied (canvas updated) -> presented, receiver clock only.
    public var applyToPresentMs: [Double] = []
    private var appliedAt: [UInt64: UInt64] = [:]
    public var totalApplied: UInt64 = 0, totalPresented: UInt64 = 0, totalSuperseded: UInt64 = 0, totalLate: UInt64 = 0
    public var startedNs = PLClock.now()
    public var intervalStartNs = PLClock.now()
    public var activeNs: UInt64 = 0, activePresented: UInt64 = 0
    public var refreshNs: UInt64 = 0
    public var classifier = SkipClassifier()
    public init() {}

    public mutating func didApply(_ seq: UInt64, bytes: Int, at t: UInt64) {
        applied += 1; totalApplied += 1; self.bytes += UInt64(bytes)
        classifier.applied(seq, at: t)
        appliedAt[seq] = t
        if appliedAt.count > 64 { appliedAt = appliedAt.filter { $0.key + 32 > seq } }
    }

    public mutating func didPresent(_ seq: UInt64, at t: UInt64, rxNs: UInt64?) {
        let (sup, late) = classifier.presented(seq, at: t, periodNs: refreshNs)
        presented += 1; totalPresented += 1
        superseded += sup; totalSuperseded += sup
        self.late += late; totalLate += late
        if let rx = rxNs, t > rx { latMs.append(Double(t - rx) / 1e6) }
        if let a = appliedAt.removeValue(forKey: seq), t > a { applyToPresentMs.append(Double(t - a) / 1e6) }
    }

    /// The live numbers for the panels and the overlay (last completed interval).
    public struct Snapshot: Equatable, Sendable {
        public var refreshHz = 0.0, updatesPerS = 0.0, appliedFps = 0.0, gbitS = 0.0, p50 = 0.0, p95 = 0.0
        public var superseded: UInt64 = 0, late: UInt64 = 0, active = false
        public var applyP50 = 0.0, applyP95 = 0.0
        public var sessionS = 0.0, activeS = 0.0, activeUpdatesPerS = 0.0
        public var totalApplied: UInt64 = 0, totalPresented: UInt64 = 0, totalSuperseded: UInt64 = 0, totalLate: UInt64 = 0
        public init() {}
    }

    /// Takes the interval: returns the snapshot and the JSON body of the `stats` message (README field names).
    public mutating func take(now n: UInt64 = PLClock.now()) -> (Snapshot, [String: Any]) {
        let dt = max(Double(n - intervalStartNs) / 1e9, 1e-3)
        let isActive = applied > 0
        if isActive { activeNs += n - intervalStartNs; activePresented += presented }
        intervalStartNs = n
        let l = latMs.sorted(); latMs.removeAll(keepingCapacity: true)
        func pct(_ p: Double) -> Double { l.isEmpty ? 0 : l[Int((Double(l.count - 1) * p).rounded())] }
        var s = Snapshot()
        s.refreshHz = refreshNs > 0 ? 1e9 / Double(refreshNs) : 0
        s.updatesPerS = Double(presented) / dt
        s.appliedFps = Double(applied) / dt
        s.gbitS = Double(bytes) * 8 / dt / 1e9
        s.p50 = pct(0.5); s.p95 = pct(0.95)
        let ap = applyToPresentMs.sorted(); applyToPresentMs.removeAll(keepingCapacity: true)
        if !ap.isEmpty { s.applyP50 = ap[Int((Double(ap.count - 1) * 0.5).rounded())]; s.applyP95 = ap[Int((Double(ap.count - 1) * 0.95).rounded())] }
        s.superseded = superseded; s.late = late; s.active = isActive
        s.sessionS = Double(n - startedNs) / 1e9
        s.activeS = Double(activeNs) / 1e9
        s.activeUpdatesPerS = s.activeS > 0 ? Double(activePresented) / s.activeS : 0
        s.totalApplied = totalApplied; s.totalPresented = totalPresented; s.totalSuperseded = totalSuperseded; s.totalLate = totalLate
        let json: [String: Any] = [
            "t": "stats", "refresh_hz": s.refreshHz, "updates_per_s": s.updatesPerS, "presented_fps": s.updatesPerS,
            "applied_fps": s.appliedFps, "superseded": s.superseded, "late": s.late, "dropped": s.superseded + s.late,
            "active": s.active, "gbit_s": s.gbitS, "recv_to_present_ms_p50": s.p50, "recv_to_present_ms_p95": s.p95,
            "session_s": s.sessionS, "active_s": s.activeS, "idle_s": max(0, s.sessionS - s.activeS),
            "active_updates_per_s": s.activeUpdatesPerS, "total_applied": totalApplied, "total_presented": totalPresented,
            "total_superseded": totalSuperseded, "total_late": totalLate,
        ]
        applied = 0; presented = 0; superseded = 0; late = 0; bytes = 0
        return (s, json)
    }

    /// One line per interval for the log while frames flow: receiver clock only, no offset involved.
    public static func line(_ s: Snapshot) -> String {
        String(format: "stats: applied %.0f/s presented %.0f/s | recv->present p50 %.1f p95 %.1f ms | applied->present p50 %.1f p95 %.1f ms | superseded %llu late %llu | %.2f Gbit/s",
               s.appliedFps, s.updatesPerS, s.p50, s.p95, s.applyP50, s.applyP95, s.superseded, s.late, s.gbitS)
    }

    /// One line for the log when a session ends (same shape as linux "session summary").
    public func summary(sender: String, now n: UInt64 = PLClock.now()) -> String {
        let secs = Double(n - startedNs) / 1e9, act = Double(activeNs) / 1e9
        return String(format: "session summary: %@: %.0fs total, %.0fs active, %.0fs idle; %.1f updates/s over active time, display refresh %.2f Hz; %llu applied, %llu presented, %llu superseded, %llu late",
                      sender, secs, act, max(0, secs - act), act > 0 ? Double(activePresented) / act : 0,
                      refreshNs > 0 ? 1e9 / Double(refreshNs) : 0, totalApplied, totalPresented, totalSuperseded, totalLate)
    }
}
